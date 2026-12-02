//! Embedded icons for the Desk.

use std::borrow::Cow;

use gpui::{AssetSource, SharedString};

const ICONS: [(&str, &[u8]); 25] = [
    (
        "icons/claude.svg",
        include_bytes!("../assets/icons/claude.svg"),
    ),
    (
        "icons/codex.svg",
        include_bytes!("../assets/icons/codex.svg"),
    ),
    (
        "icons/gemini.svg",
        include_bytes!("../assets/icons/gemini.svg"),
    ),
    (
        "icons/cursor.svg",
        include_bytes!("../assets/icons/cursor.svg"),
    ),
    (
        "icons/copilot.svg",
        include_bytes!("../assets/icons/copilot.svg"),
    ),
    (
        "icons/antigravity.svg",
        include_bytes!("../assets/icons/antigravity.svg"),
    ),
    (
        "icons/opencode.svg",
        include_bytes!("../assets/icons/opencode.svg"),
    ),
    ("icons/pi.svg", include_bytes!("../assets/icons/pi.svg")),
    ("icons/omp.svg", include_bytes!("../assets/icons/omp.svg")),
    (
        "icons/vscode.svg",
        include_bytes!("../assets/icons/vscode.svg"),
    ),
    ("icons/sun.svg", include_bytes!("../assets/icons/sun.svg")),
    ("icons/moon.svg", include_bytes!("../assets/icons/moon.svg")),
    (
        "icons/activity.svg",
        include_bytes!("../assets/icons/activity.svg"),
    ),
    (
        "icons/timeline.svg",
        include_bytes!("../assets/icons/timeline.svg"),
    ),
    (
        "icons/shield.svg",
        include_bytes!("../assets/icons/shield.svg"),
    ),
    ("icons/gear.svg", include_bytes!("../assets/icons/gear.svg")),
    (
        "icons/sidebar.svg",
        include_bytes!("../assets/icons/sidebar.svg"),
    ),
    (
        "icons/panel-right.svg",
        include_bytes!("../assets/icons/panel-right.svg"),
    ),
    (
        "icons/search.svg",
        include_bytes!("../assets/icons/search.svg"),
    ),
    ("icons/help.svg", include_bytes!("../assets/icons/help.svg")),
    ("icons/file.svg", include_bytes!("../assets/icons/file.svg")),
    (
        "icons/event.svg",
        include_bytes!("../assets/icons/event.svg"),
    ),
    (
        "icons/quote.svg",
        include_bytes!("../assets/icons/quote.svg"),
    ),
    ("icons/book.svg", include_bytes!("../assets/icons/book.svg")),
    (
        "icons/signal.svg",
        include_bytes!("../assets/icons/signal.svg"),
    ),
];

/// Serves the SVG icons compiled into the desk binary.
pub struct DeskAssets;

impl AssetSource for DeskAssets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(ICONS
            .iter()
            .find(|(icon, _)| *icon == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        let prefix = path.trim_end_matches('/');
        Ok(ICONS
            .iter()
            .filter(|(icon, _)| icon.starts_with(prefix))
            .map(|(icon, _)| SharedString::from(*icon))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    const SHELL_OUTLINE_ICONS: [&str; 13] = [
        "icons/activity.svg",
        "icons/timeline.svg",
        "icons/shield.svg",
        "icons/gear.svg",
        "icons/sidebar.svg",
        "icons/panel-right.svg",
        "icons/search.svg",
        "icons/help.svg",
        "icons/file.svg",
        "icons/event.svg",
        "icons/quote.svg",
        "icons/book.svg",
        "icons/signal.svg",
    ];

    #[test]
    fn desk_assets_serve_harness_icons() {
        let icons = DeskAssets.list("icons").unwrap();
        for path in [
            "icons/sun.svg",
            "icons/moon.svg",
            "icons/activity.svg",
            "icons/timeline.svg",
            "icons/shield.svg",
            "icons/gear.svg",
            "icons/sidebar.svg",
            "icons/panel-right.svg",
            "icons/search.svg",
            "icons/help.svg",
            "icons/file.svg",
            "icons/event.svg",
            "icons/quote.svg",
            "icons/book.svg",
            "icons/signal.svg",
        ] {
            assert!(
                icons.iter().any(|icon| icon.as_ref() == path),
                "missing {path}"
            );
        }
        assert_eq!(icons.len(), ICONS.len());
        for path in icons {
            let bytes = DeskAssets.load(&path).unwrap().expect(&path);
            assert!(std::str::from_utf8(&bytes).unwrap().contains("<svg"));
        }
        assert!(DeskAssets.load("icons/missing.svg").unwrap().is_none());
    }

    #[test]
    fn desk_assets_list_respects_prefix() {
        assert_eq!(
            DeskAssets.list("icons/").unwrap(),
            DeskAssets.list("icons").unwrap()
        );
        assert_eq!(DeskAssets.list("").unwrap().len(), ICONS.len());
        assert_eq!(
            DeskAssets.list("icons/panel").unwrap(),
            vec![SharedString::from("icons/panel-right.svg")]
        );
        assert!(DeskAssets.list("missing").unwrap().is_empty());
    }

    #[test]
    fn desk_assets_outline_icons_follow_svg_style() {
        let mut seen_paths = HashSet::new();
        let mut seen_bytes = HashSet::new();
        for (path, bytes) in ICONS {
            assert!(seen_paths.insert(path), "duplicate icon path {path}");
            assert!(seen_bytes.insert(bytes), "duplicate icon bytes at {path}");
        }

        for path in SHELL_OUTLINE_ICONS {
            let bytes = DeskAssets.load(path).unwrap().expect(path);
            let svg = std::str::from_utf8(&bytes).unwrap();
            for required in [
                "xmlns=\"http://www.w3.org/2000/svg\"",
                "viewBox=\"0 0 24 24\"",
                "fill=\"none\"",
                "stroke=\"currentColor\"",
                "stroke-width=\"1.55\"",
                "stroke-linecap=\"round\"",
                "stroke-linejoin=\"round\"",
                "</svg>",
            ] {
                assert!(svg.contains(required), "{path} missing {required}");
            }
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "requires a Windows desktop"]
    fn desk_assets_paint_all_icons_in_gpui() {
        use std::{cell::RefCell, rc::Rc};

        use gpui::{
            App, AppContext, Application, Bounds, Context, Element, ElementId, GlobalElementId,
            InspectorElementId, IntoElement, LayoutId, Pixels, Render, TransformationMatrix,
            Window, WindowOptions, px, size, white,
        };

        type Results = Rc<RefCell<Vec<(&'static str, Result<(), String>)>>>;

        struct PaintIcons(Results);

        impl Element for PaintIcons {
            type RequestLayoutState = ();
            type PrepaintState = ();

            fn id(&self) -> Option<ElementId> {
                None
            }

            fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
                None
            }

            fn request_layout(
                &mut self,
                _: Option<&GlobalElementId>,
                _: Option<&InspectorElementId>,
                window: &mut Window,
                cx: &mut App,
            ) -> (LayoutId, ()) {
                (window.request_layout(Default::default(), [], cx), ())
            }

            fn prepaint(
                &mut self,
                _: Option<&GlobalElementId>,
                _: Option<&InspectorElementId>,
                _: Bounds<Pixels>,
                _: &mut (),
                _: &mut Window,
                _: &mut App,
            ) {
            }

            fn paint(
                &mut self,
                _: Option<&GlobalElementId>,
                _: Option<&InspectorElementId>,
                _: Bounds<Pixels>,
                _: &mut (),
                _: &mut (),
                window: &mut Window,
                cx: &mut App,
            ) {
                let mut results = self.0.borrow_mut();
                if !results.is_empty() {
                    return;
                }
                let icon_bounds = Bounds {
                    origin: Default::default(),
                    size: size(px(16.0), px(16.0)),
                };
                for (path, _) in ICONS {
                    let outcome = window
                        .paint_svg(
                            icon_bounds,
                            SharedString::from(path),
                            TransformationMatrix::unit(),
                            white(),
                            cx,
                        )
                        .map_err(|err| err.to_string());
                    results.push((path, outcome));
                }
            }
        }

        impl IntoElement for PaintIcons {
            type Element = Self;

            fn into_element(self) -> Self::Element {
                self
            }
        }

        struct Probe(Results);

        impl Render for Probe {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                PaintIcons(self.0.clone())
            }
        }

        let results = Results::default();
        let capture = results.clone();
        Application::new().with_assets(DeskAssets).run(move |cx| {
            let options = WindowOptions {
                show: false,
                focus: false,
                ..Default::default()
            };
            cx.open_window(options, |_, cx| cx.new(|_| Probe(capture)))
                .unwrap();
            cx.quit();
        });

        let results = results.borrow();
        assert_eq!(results.len(), ICONS.len());
        for (path, outcome) in results.iter() {
            assert!(outcome.is_ok(), "GPUI failed to paint {path}: {outcome:?}");
        }
    }
}
