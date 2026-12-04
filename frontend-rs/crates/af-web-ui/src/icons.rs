//! Stroke icons for the UI v2 layer (`docs/design-system.md`, "UI v2").
//!
//! Shapes follow the Lucide icon set (ISC License; icons derived from Feather
//! are MIT). The license text ships with the bundle from
//! `frontend-rs/public/LICENSE-Lucide.txt`. Each icon is drawn on a 24px grid
//! with `currentColor` strokes, so it takes the text color of its parent. Size
//! it with CSS (`.af-icon` is 16px; v2 components set their own sizes).
use leptos::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum IconName {
    Activity,
    ArrowDownUp,
    ArrowRight,
    ArrowUp,
    Check,
    ChevronDown,
    ChevronRight,
    CircleAlert,
    CircleHelp,
    Cloud,
    Copy,
    Cpu,
    Download,
    Gauge,
    Gpu,
    HardDrive,
    History,
    Info,
    Lock,
    Maximize,
    MemoryStick,
    MessageSquare,
    Minus,
    Monitor,
    MoreHorizontal,
    PanelLeft,
    Plus,
    RefreshCw,
    Search,
    Server,
    ShieldAlert,
    ShieldCheck,
    SlidersHorizontal,
    Sparkles,
    SquarePen,
    Terminal,
    Thermometer,
    Trash,
    Upload,
    X,
}

impl IconName {
    /// Every icon, for tests and catalogs.
    pub const ALL: [IconName; 40] = [
        IconName::Activity,
        IconName::ArrowDownUp,
        IconName::ArrowRight,
        IconName::ArrowUp,
        IconName::Check,
        IconName::ChevronDown,
        IconName::ChevronRight,
        IconName::CircleAlert,
        IconName::CircleHelp,
        IconName::Cloud,
        IconName::Copy,
        IconName::Cpu,
        IconName::Download,
        IconName::Gauge,
        IconName::Gpu,
        IconName::HardDrive,
        IconName::History,
        IconName::Info,
        IconName::Lock,
        IconName::Maximize,
        IconName::MemoryStick,
        IconName::MessageSquare,
        IconName::Minus,
        IconName::Monitor,
        IconName::MoreHorizontal,
        IconName::PanelLeft,
        IconName::Plus,
        IconName::RefreshCw,
        IconName::Search,
        IconName::Server,
        IconName::ShieldAlert,
        IconName::ShieldCheck,
        IconName::SlidersHorizontal,
        IconName::Sparkles,
        IconName::SquarePen,
        IconName::Terminal,
        IconName::Thermometer,
        IconName::Trash,
        IconName::Upload,
        IconName::X,
    ];

    /// The icon's outline as SVG path data on a 24×24 grid. Circles and
    /// rectangles with curved corners are written as paths, so one element type suffices.
    pub fn paths(self) -> &'static [&'static str] {
        match self {
            IconName::Activity => &["M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2"],
            IconName::ArrowDownUp => &[
                "m3 16 4 4 4-4",
                "M7 20V4",
                "m21 8-4-4-4 4",
                "M17 4v16",
            ],
            IconName::ArrowRight => &["M5 12h14", "m12 5 7 7-7 7"],
            IconName::ArrowUp => &["m5 12 7-7 7 7", "M12 19V5"],
            IconName::Check => &["M20 6 9 17l-5-5"],
            IconName::ChevronDown => &["m6 9 6 6 6-6"],
            IconName::ChevronRight => &["m9 18 6-6-6-6"],
            IconName::CircleAlert => &[
                "M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0",
                "M12 8v4",
                "M12 16h.01",
            ],
            IconName::CircleHelp => &[
                "M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0",
                "M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3",
                "M12 17h.01",
            ],
            IconName::Cloud => &["M17.5 19H9a7 7 0 1 1 6.71-9h1.79a4.5 4.5 0 1 1 0 9Z"],
            IconName::Copy => &[
                "M10 8h10a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H10a2 2 0 0 1-2-2V10a2 2 0 0 1 2-2z",
                "M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2",
            ],
            IconName::Cpu => &[
                "M6 4h12a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z",
                "M10 9h4a1 1 0 0 1 1 1v4a1 1 0 0 1-1 1h-4a1 1 0 0 1-1-1v-4a1 1 0 0 1 1-1z",
                "M15 2v2",
                "M15 20v2",
                "M2 15h2",
                "M2 9h2",
                "M20 15h2",
                "M20 9h2",
                "M9 2v2",
                "M9 20v2",
            ],
            IconName::Download => &[
                "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4",
                "m7 10 5 5 5-5",
                "M12 15V3",
            ],
            IconName::Gauge => &[
                "m12 14 4-4",
                "M3.34 19a10 10 0 1 1 17.32 0",
            ],
            IconName::Gpu => &[
                "M4 6h16a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2z",
                "M6.5 12a2.5 2.5 0 1 0 5 0a2.5 2.5 0 1 0-5 0",
                "M15 10h3",
                "M15 14h3",
                "M6 18v2",
                "M18 18v2",
            ],
            IconName::HardDrive => &[
                "M22 12H2",
                "M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z",
                "M6 16h.01",
                "M10 16h.01",
            ],
            IconName::History => &[
                "M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8",
                "M3 3v5h5",
                "M12 7v5l4 2",
            ],
            IconName::Info => &[
                "M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0",
                "M12 16v-4",
                "M12 8h.01",
            ],
            IconName::Lock => &[
                "M5 11h14a2 2 0 0 1 2 2v7a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-7a2 2 0 0 1 2-2z",
                "M7 11V7a5 5 0 0 1 10 0v4",
            ],
            IconName::Maximize => &[
                "M8 3H5a2 2 0 0 0-2 2v3",
                "M21 8V5a2 2 0 0 0-2-2h-3",
                "M3 16v3a2 2 0 0 0 2 2h3",
                "M16 21h3a2 2 0 0 0 2-2v-3",
            ],
            IconName::MemoryStick => &[
                "M6 19v-3",
                "M10 19v-3",
                "M14 19v-3",
                "M18 19v-3",
                "M8 11V9",
                "M16 11V9",
                "M12 11V9",
                "M2 15h20",
                "M2 7a2 2 0 0 1 2-2h16a2 2 0 0 1 2 2v1.1a2 2 0 0 0 0 3.837V17a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-5.1a2 2 0 0 0 0-3.837Z",
            ],
            IconName::MessageSquare => &["M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"],
            IconName::Minus => &["M5 12h14"],
            IconName::Monitor => &[
                "M4 3h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z",
                "M8 21h8",
                "M12 17v4",
            ],
            IconName::MoreHorizontal => &[
                "M11 12a1 1 0 1 0 2 0a1 1 0 1 0-2 0",
                "M18 12a1 1 0 1 0 2 0a1 1 0 1 0-2 0",
                "M4 12a1 1 0 1 0 2 0a1 1 0 1 0-2 0",
            ],
            IconName::PanelLeft => &[
                "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z",
                "M9 3v18",
            ],
            IconName::Plus => &["M5 12h14", "M12 5v14"],
            IconName::RefreshCw => &[
                "M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8",
                "M21 3v5h-5",
                "M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16",
                "M8 16H3v5",
            ],
            IconName::Search => &["M3 11a8 8 0 1 0 16 0a8 8 0 1 0-16 0", "m21 21-4.3-4.3"],
            IconName::Server => &[
                "M4 2h16a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2z",
                "M4 14h16a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-4a2 2 0 0 1 2-2z",
                "M6 6h.01",
                "M6 18h.01",
            ],
            IconName::ShieldAlert => &[
                "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z",
                "M12 8v4",
                "M12 16h.01",
            ],
            IconName::ShieldCheck => &[
                "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z",
                "m9 12 2 2 4-4",
            ],
            IconName::SlidersHorizontal => &[
                "M20 7h-9",
                "M14 17H5",
                "M14 17a3 3 0 1 0 6 0a3 3 0 1 0-6 0",
                "M4 7a3 3 0 1 0 6 0a3 3 0 1 0-6 0",
            ],
            IconName::Sparkles => &[
                "M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z",
                "M20 3v4",
                "M22 5h-4",
                "M4 17v2",
                "M5 18H3",
            ],
            IconName::SquarePen => &[
                "M12 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7",
                "M18.375 2.625a1 1 0 0 1 3 3l-9.013 9.014a2 2 0 0 1-.853.505l-2.873.84a.5.5 0 0 1-.62-.62l.84-2.873a2 2 0 0 1 .506-.852z",
            ],
            IconName::Terminal => &["m4 17 6-6-6-6", "M12 19h8"],
            IconName::Thermometer => &["M14 4v10.54a4 4 0 1 1-4 0V4a2 2 0 0 1 4 0Z"],
            IconName::Trash => &[
                "M3 6h18",
                "M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6",
                "M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2",
            ],
            IconName::Upload => &[
                "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4",
                "m17 8-5-5-5 5",
                "M12 3v12",
            ],
            IconName::X => &["M18 6 6 18", "m6 6 12 12"],
        }
    }
}

/// A decorative stroke icon. It is hidden from assistive technology, so the
/// control that holds it must carry its own accessible name.
#[component]
pub fn Icon(name: IconName, #[prop(optional, into)] class: String) -> impl IntoView {
    let class = if class.is_empty() {
        "af-icon".to_string()
    } else {
        format!("af-icon {class}")
    };
    view! {
        <svg
            class=class
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            stroke-width="1.75"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
            focusable="false"
        >
            {name.paths().iter().map(|d| view! { <path d=*d /> }).collect_view()}
        </svg>
    }
}

#[cfg(test)]
mod tests {
    use super::IconName;

    #[test]
    fn every_icon_has_path_data() {
        for icon in IconName::ALL {
            let paths = icon.paths();
            assert!(!paths.is_empty(), "{icon:?} has no paths");
            for d in paths {
                assert!(
                    d.starts_with('M') || d.starts_with('m'),
                    "{icon:?} path must start with a moveto: {d}"
                );
            }
        }
    }
}
