#import "vp_swizzle.h"
#import "vp_log.h"
#import "vp_state.h"

#import <string.h>

BOOL vp_swizzle_instance(Class cls, SEL sel, IMP imp, IMP *orig, const char *expectedEncoding,
                         NSString *tag) {
    Method method = class_getInstanceMethod(cls, sel);
    if (!method) {
        vp_log_event(@"swizzle_skip", @{ @"tag": tag ?: @"?", @"reason": @"missing_selector",
                                         @"selector": NSStringFromSelector(sel) ?: @"?" });
        gVP.hooks_ok = NO;
        return NO;
    }
    const char *encoding = method_getTypeEncoding(method);
    if (expectedEncoding && (!encoding || strcmp(encoding, expectedEncoding) != 0)) {
        vp_log_event(@"swizzle_skip", @{
            @"tag": tag ?: @"?",
            @"reason": @"encoding_mismatch",
            @"selector": NSStringFromSelector(sel) ?: @"?",
            @"expected": @(expectedEncoding),
            @"measured": encoding ? @(encoding) : @"?",
        });
        gVP.hooks_ok = NO;
        gVP.manifest_ok = NO;
        return NO;
    }
    IMP previous = method_setImplementation(method, imp);
    if (orig) *orig = previous;
    return YES;
}

BOOL vp_swizzle_class(Class cls, SEL sel, IMP imp, IMP *orig, const char *expectedEncoding,
                      NSString *tag) {
    Method method = class_getClassMethod(cls, sel);
    if (!method) {
        vp_log_event(@"swizzle_skip", @{ @"tag": tag ?: @"?", @"reason": @"missing_class_selector",
                                         @"selector": NSStringFromSelector(sel) ?: @"?" });
        gVP.hooks_ok = NO;
        return NO;
    }
    const char *encoding = method_getTypeEncoding(method);
    if (expectedEncoding && (!encoding || strcmp(encoding, expectedEncoding) != 0)) {
        vp_log_event(@"swizzle_skip", @{
            @"tag": tag ?: @"?",
            @"reason": @"encoding_mismatch",
            @"selector": NSStringFromSelector(sel) ?: @"?",
            @"expected": @(expectedEncoding),
            @"measured": encoding ? @(encoding) : @"?",
        });
        gVP.hooks_ok = NO;
        gVP.manifest_ok = NO;
        return NO;
    }
    IMP previous = method_setImplementation(method, imp);
    if (orig) *orig = previous;
    return YES;
}
