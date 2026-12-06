#import "vp_capture.h"
#import "vp_features.h"
#import "vp_log.h"
#import "vp_state.h"

#import <CoreGraphics/CoreGraphics.h>
#import <math.h>
#import <stdlib.h>
#import <string.h>

/// Test-only fault for the capture-content red proof: substitute the statistics of an opaque,
/// perfectly uniform window. A blank white window is exactly coverage 1.0, luminance 255,
/// stddev 0; the content check must reject it even though the old opacity check accepted it.
static bool vp_capture_blank_fault(void) {
    const char *value = getenv("GLANCE_VCAPTUREBLANK");
    return value && value[0] && strcmp(value, "0") != 0;
}

static void vp_capture_stats(
    NSBitmapImageRep *rep, double *coverage, double *luminance, double *stddev) {
    NSInteger width = rep.pixelsWide;
    NSInteger height = rep.pixelsHigh;
    if (width <= 0 || height <= 0) return;
    size_t sampleWidth = 64, sampleHeight = 64;
    uint8_t *buffer = calloc(sampleWidth * sampleHeight * 4, 1);
    if (!buffer) return;
    CGColorSpaceRef space = CGColorSpaceCreateDeviceRGB();
    CGContextRef context = CGBitmapContextCreate(
        buffer, sampleWidth, sampleHeight, 8, sampleWidth * 4, space,
        (CGBitmapInfo)kCGImageAlphaPremultipliedLast);
    CGColorSpaceRelease(space);
    if (context) {
        CGContextDrawImage(context, CGRectMake(0, 0, sampleWidth, sampleHeight), rep.CGImage);
        size_t opaque = 0;
        double sum = 0, sum_sq = 0;
        for (size_t i = 0; i < sampleWidth * sampleHeight; i++) {
            if (buffer[i * 4 + 3]) opaque++;
            double lum = (buffer[i * 4] + buffer[i * 4 + 1] + buffer[i * 4 + 2]) / 3.0;
            sum += lum;
            sum_sq += lum * lum;
        }
        double count = (double)(sampleWidth * sampleHeight);
        double mean = sum / count;
        double variance = sum_sq / count - mean * mean;
        *coverage = (double)opaque / count;
        *luminance = mean;
        *stddev = sqrt(variance > 0 ? variance : 0);
        if (vp_capture_blank_fault()) {
            *coverage = 1.0;
            *luminance = 255.0;
            *stddev = 0.0;
        }
        CGContextRelease(context);
    }
    free(buffer);
}

void vp_capture_windows(NSString *which, NSString *dir) {
    if (!vp_feature_enabled("VCAPTURE")) return;
    if (!dir) return;
    [[NSFileManager defaultManager] createDirectoryAtPath:dir
                              withIntermediateDirectories:YES
                                               attributes:nil
                                                    error:NULL];
    for (NSWindow *window in NSApp.windows) {
        if (!window.isVisible) continue;
        if (![which isEqualToString:@"all"] && window.windowNumber != which.integerValue) continue;
        NSBitmapImageRep *rep = nil;
        NSString *method = @"windowserver";
        CGImageRef image = CGWindowListCreateImage(
            CGRectNull, kCGWindowListOptionIncludingWindow, (CGWindowID)window.windowNumber,
            kCGWindowImageBoundsIgnoreFraming | kCGWindowImageBestResolution);
        if (image) {
            rep = [[NSBitmapImageRep alloc] initWithCGImage:image];
            CGImageRelease(image);
        } else {
            // A below-wallpaper window is absent from the WindowServer on-screen list, so
            // CGWindowListCreateImage returns nil. Draw the app's own view tree instead.
            NSView *view = window.contentView;
            if (view) {
                rep = [view bitmapImageRepForCachingDisplayInRect:view.bounds];
                if (rep) {
                    [view cacheDisplayInRect:view.bounds toBitmapImageRep:rep];
                    method = @"view_cache";
                }
            }
        }
        if (!rep) {
            vp_log_event(@"capture", @{ @"window": @(window.windowNumber), @"ok": @NO,
                                         @"reason": @"no_image" });
            continue;
        }
        double coverage = 0, luminance = 0, stddev = 0;
        vp_capture_stats(rep, &coverage, &luminance, &stddev);
        NSString *path =
            [dir stringByAppendingPathComponent:[NSString stringWithFormat:@"win-%ld.png",
                                                                           (long)window.windowNumber]];
        NSData *png = [rep representationUsingType:NSBitmapImageFileTypePNG properties:@{}];
        BOOL wrote = png && [png writeToFile:path atomically:YES];
        vp_log_event(@"capture", @{
            @"window": @(window.windowNumber),
            @"ok": @(wrote),
            @"method": method,
            @"width": @(rep.pixelsWide),
            @"height": @(rep.pixelsHigh),
            @"coverage": @(coverage),
            @"luminance": @(luminance),
            @"stddev": @(stddev),
            @"ws_alpha": @(window.alphaValue),
            @"path": path,
        });
    }
}
