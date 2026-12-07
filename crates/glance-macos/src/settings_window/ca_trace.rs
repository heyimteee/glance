//! QA-only Core Animation instrumentation for the Settings window.
//!
//! Enabled with `GLANCE_CA_TRACE=1`. Counts `drawRect` calls per view class and can dump the
//! view/layer tree, so a measurement can name the views that draw through AppKit's layer
//! contents path. It is inert (one `OnceLock` check) when the variable is absent.

use std::cell::RefCell;
use std::collections::BTreeMap;

use objc2::runtime::AnyObject;
use objc2_app_kit::NSView;

thread_local! {
    static ENABLED: std::cell::OnceCell<bool> = const { std::cell::OnceCell::new() };
    static DRAWS: RefCell<BTreeMap<&'static str, u64>> = const { RefCell::new(BTreeMap::new()) };
}

pub fn enabled() -> bool {
    ENABLED.with(|slot| {
        *slot.get_or_init(|| {
            std::env::var_os("GLANCE_CA_TRACE").is_some()
                || std::env::args().any(|arg| arg == "--ca-trace")
        })
    })
}

pub fn count(class: &'static str) {
    if !enabled() {
        return;
    }
    DRAWS.with(|draws| {
        *draws.borrow_mut().entry(class).or_insert(0) += 1;
    });
}

pub fn reset_draws() {
    DRAWS.with(|draws| draws.borrow_mut().clear());
}

fn draws_summary() -> String {
    DRAWS.with(|draws| {
        let draws = draws.borrow();
        let mut out = String::new();
        for (class, count) in draws.iter() {
            if !out.is_empty() {
                out.push(',');
            }
            out.push_str(&format!("{class}={count}"));
        }
        if out.is_empty() {
            out.push_str("none");
        }
        out
    })
}

#[derive(Default)]
struct Aggregate {
    views: u64,
    layers: u64,
    contents: u64,
    backgrounds: u64,
    masked: u64,
    async_layers: u64,
}

fn class_name(object: &AnyObject) -> String {
    AnyObject::class(object)
        .name()
        .to_string_lossy()
        .into_owned()
}

/// Walks the view tree and logs one line per class with the layer facts that decide the drawing
/// path. Returns a compact summary (for a `GATE`/`CAPROBE` log line).
pub fn report(root: &NSView, tag: &str) -> String {
    if !enabled() {
        return String::from("disabled");
    }
    let mut per_class: BTreeMap<String, Aggregate> = BTreeMap::new();
    let mut order: Vec<*const NSView> = Vec::new();
    fn walk(
        view: &NSView,
        depth: usize,
        per_class: &mut BTreeMap<String, Aggregate>,
        order: &mut Vec<*const NSView>,
        lines: &mut Vec<String>,
    ) {
        let class = class_name(view);
        let layer = view.layer();
        let layer_class = layer
            .as_deref()
            .map(|layer| class_name(layer))
            .unwrap_or_else(|| String::from("nil"));
        let (contents, background, masked, async_layer) = match layer.as_deref() {
            Some(layer) => (
                // SAFETY: `contents` is a borrowed layer property (an id/CFType).
                unsafe { layer.contents().is_some() },
                layer.backgroundColor().is_some(),
                layer.masksToBounds(),
                layer.drawsAsynchronously(),
            ),
            _ => (false, false, false, false),
        };
        let entry = per_class.entry(class.clone()).or_default();
        entry.views += 1;
        entry.layers += u64::from(layer.is_some());
        entry.contents += u64::from(contents);
        entry.backgrounds += u64::from(background);
        entry.masked += u64::from(masked);
        entry.async_layers += u64::from(async_layer);
        if depth <= 2 || layer.is_some() {
            lines.push(format!(
                "  d={depth} {class} wantsLayer={} layer={layer_class} contents={contents} bg={background} mask={masked} async={async_layer} hidden={}",
                view.wantsLayer(),
                view.isHidden()
            ));
        }
        order.push(view as *const NSView);
        for sub in view.subviews().iter() {
            walk(&sub, depth + 1, per_class, order, lines);
        }
    }
    let mut classes = Vec::new();
    let mut lines = Vec::new();
    walk(root, 0, &mut per_class, &mut order, &mut lines);
    for (class, agg) in per_class {
        classes.push(format!(
            "{class}:views={} layers={} contents={} bg={} mask={} async={}",
            agg.views, agg.layers, agg.contents, agg.backgrounds, agg.masked, agg.async_layers
        ));
    }
    glance_core::diag::event(glance_core::diag::Level::Debug, "settings.ca")
        .field("tag", tag)
        .field("kind", "draws")
        .field("value", draws_summary())
        .emit();
    for line in &lines {
        glance_core::diag::event(glance_core::diag::Level::Debug, "settings.ca")
            .field("tag", tag)
            .field("kind", "tree")
            .field("value", line)
            .emit();
    }
    for line in &classes {
        glance_core::diag::event(glance_core::diag::Level::Debug, "settings.ca")
            .field("tag", tag)
            .field("kind", "class")
            .field("value", line)
            .emit();
    }
    format!("classes={} draws={}", classes.join(";"), draws_summary())
}
