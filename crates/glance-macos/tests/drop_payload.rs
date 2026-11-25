//! macOS pasteboard contract for the bounded drop-payload classifier (ticket #16).
//!
//! These tests use a unique pasteboard (never the user's clipboard) to prove that real AppKit
//! type strings and PNG data round-trip into the same classifier/probe the overlay drop view
//! uses. The actual Finder/browser drag gesture remains live QA.

#[cfg(target_os = "macos")]
mod macos {
    use glance_core::drop_payload::{
        DropPayloadKind, ImageFormat, classify_payload_types, probe_image,
    };
    use objc2_app_kit::{
        NSFilePromiseReceiver, NSPasteboard, NSPasteboardTypePNG, NSPasteboardTypeTIFF,
    };
    use objc2_foundation::NSData;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(33);
        out.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        out
    }

    fn type_names(pasteboard: &NSPasteboard) -> Vec<String> {
        pasteboard
            .types()
            .map(|types| types.to_vec().iter().map(|t| t.to_string()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn appkit_pasteboard_constants_match_the_bounded_classifier() {
        // SAFETY: AppKit string constants are process-wide and valid for the whole run.
        let (png, tiff) = unsafe { (NSPasteboardTypePNG, NSPasteboardTypeTIFF) };
        assert_eq!(png.to_string(), "public.png");
        assert_eq!(tiff.to_string(), "public.tiff");
        assert_eq!(
            classify_payload_types(&[png.to_string()]),
            DropPayloadKind::Image(ImageFormat::Png)
        );
        assert_eq!(
            classify_payload_types(&[tiff.to_string()]),
            DropPayloadKind::Image(ImageFormat::Tiff)
        );
    }

    #[test]
    fn appkit_promise_readable_types_match_the_registered_promise_type() {
        let readable: Vec<String> = NSFilePromiseReceiver::readableDraggedTypes()
            .to_vec()
            .iter()
            .map(|t| t.to_string())
            .collect();
        assert!(
            readable
                .iter()
                .any(|t| t == "com.apple.pasteboard.promised-file-content-type"),
            "promise receivers must advertise the type the drop view registers: {readable:?}"
        );
        assert_eq!(
            classify_payload_types(&readable),
            DropPayloadKind::FilePromises
        );
    }

    #[test]
    fn a_unique_pasteboard_round_trips_png_bytes_into_the_probe() {
        let pasteboard = NSPasteboard::pasteboardWithUniqueName();
        pasteboard.clearContents();
        let payload = png(64, 32);
        let data = NSData::with_bytes(&payload);
        // SAFETY: AppKit string constants are process-wide and valid for the whole run.
        let png_type = unsafe { NSPasteboardTypePNG };
        assert!(pasteboard.setData_forType(Some(&data), png_type));
        assert_eq!(
            classify_payload_types(&type_names(&pasteboard)),
            DropPayloadKind::Image(ImageFormat::Png)
        );

        let read = pasteboard
            .dataForType(png_type)
            .expect("pasteboard returns the PNG data it was given");
        let probe = probe_image(&read.to_vec()).expect("header probe accepts real PNG bytes");
        assert_eq!(probe.format, ImageFormat::Png);
        assert_eq!((probe.width, probe.height), (64, 32));
    }
}
