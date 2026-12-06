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
    Archive,
    ArrowDownUp,
    ArrowRight,
    ArrowUp,
    Calendar,
    Check,
    ChevronDown,
    ChevronLeft,
    ChevronRight,
    CircleAlert,
    CircleHelp,
    Clock,
    Cloud,
    Copy,
    Cpu,
    Database,
    Download,
    Film,
    Gauge,
    GitMerge,
    Gpu,
    HardDrive,
    History,
    Image,
    Info,
    Layers,
    List,
    Lock,
    Maximize,
    MemoryStick,
    MessageSquare,
    Minus,
    Monitor,
    MoreHorizontal,
    Music,
    PanelLeft,
    Plus,
    RefreshCw,
    Search,
    Send,
    Server,
    ShieldAlert,
    ShieldCheck,
    SlidersHorizontal,
    Sparkles,
    SquarePen,
    Terminal,
    Thermometer,
    Trash,
    Tv,
    Upload,
    Users,
    Wifi,
    X,
    // Svc/Mkt v2 additions
    Play,
    Pause,
    Square,
    RotateCw,
    ExternalLink,
    FileText,
    Key,
    Globe,
    Power,
    Wrench,
    Settings,
    Package,
    Puzzle,
    CircleArrowUp,
    Store,
    Eye,
    EyeOff,
    // Network & Cluster v2 additions
    Filter,
    GlobeArc,
    KeyRounded,
    Laptop,
    LayersRounded,
    Link,
    ListChecks,
    Network,
    Pencil,
    QrCode,
    Route,
    Shield,
    Smartphone,
    Stethoscope,
    TriangleAlert,
    // Settings v2 additions
    Bell,
    Folder,
    KeyRound,
    Mail,
    Palette,
    Tag,
    Webhook,
    // Users / Quotas / Audit v2 additions
    ArrowDown,
    ClipboardList,
    LogIn,
    Pen,
    PieChart,
    ScrollText,
    Trash2,
    User,
}

impl IconName {
    /// Every icon, for tests and catalogs.
    pub const ALL: [IconName; 102] = [
        IconName::Activity,
        IconName::Archive,
        IconName::ArrowDownUp,
        IconName::ArrowRight,
        IconName::ArrowUp,
        IconName::Calendar,
        IconName::Check,
        IconName::ChevronDown,
        IconName::ChevronLeft,
        IconName::ChevronRight,
        IconName::CircleAlert,
        IconName::CircleHelp,
        IconName::Clock,
        IconName::Cloud,
        IconName::Copy,
        IconName::Cpu,
        IconName::Database,
        IconName::Download,
        IconName::Film,
        IconName::Gauge,
        IconName::GitMerge,
        IconName::Gpu,
        IconName::HardDrive,
        IconName::History,
        IconName::Image,
        IconName::Info,
        IconName::Layers,
        IconName::List,
        IconName::Lock,
        IconName::Maximize,
        IconName::MemoryStick,
        IconName::MessageSquare,
        IconName::Minus,
        IconName::Monitor,
        IconName::MoreHorizontal,
        IconName::Music,
        IconName::PanelLeft,
        IconName::Plus,
        IconName::RefreshCw,
        IconName::Search,
        IconName::Send,
        IconName::Server,
        IconName::ShieldAlert,
        IconName::ShieldCheck,
        IconName::SlidersHorizontal,
        IconName::Sparkles,
        IconName::SquarePen,
        IconName::Terminal,
        IconName::Thermometer,
        IconName::Trash,
        IconName::Tv,
        IconName::Upload,
        IconName::Users,
        IconName::Wifi,
        IconName::X,
        // Svc/Mkt v2 additions
        IconName::Play,
        IconName::Pause,
        IconName::Square,
        IconName::RotateCw,
        IconName::ExternalLink,
        IconName::FileText,
        IconName::Key,
        IconName::Globe,
        IconName::Power,
        IconName::Wrench,
        IconName::Settings,
        IconName::Package,
        IconName::Puzzle,
        IconName::CircleArrowUp,
        IconName::Store,
        IconName::Eye,
        IconName::EyeOff,
        // Network & Cluster v2 additions
        IconName::Filter,
        IconName::GlobeArc,
        IconName::KeyRounded,
        IconName::Laptop,
        IconName::LayersRounded,
        IconName::Link,
        IconName::ListChecks,
        IconName::Network,
        IconName::Pencil,
        IconName::QrCode,
        IconName::Route,
        IconName::Shield,
        IconName::Smartphone,
        IconName::Stethoscope,
        IconName::TriangleAlert,
        // Settings v2 additions
        IconName::Bell,
        IconName::Folder,
        IconName::KeyRound,
        IconName::Mail,
        IconName::Palette,
        IconName::Tag,
        IconName::Webhook,
        // Users / Quotas / Audit v2 additions
        IconName::ArrowDown,
        IconName::ClipboardList,
        IconName::LogIn,
        IconName::Pen,
        IconName::PieChart,
        IconName::ScrollText,
        IconName::Trash2,
        IconName::User,
    ];

    /// The icon's outline as SVG path data on a 24×24 grid. Circles and
    /// rectangles with curved corners are written as paths, so one element type suffices.
    pub fn paths(self) -> &'static [&'static str] {
        match self {
            IconName::Activity => &["M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2"],
            IconName::Archive => &[
                "M3 3h18a1 1 0 0 1 1 1v3a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z",
                "M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8",
                "M10 12h4",
            ],
            IconName::ArrowDownUp => &[
                "m3 16 4 4 4-4",
                "M7 20V4",
                "m21 8-4-4-4 4",
                "M17 4v16",
            ],
            IconName::ArrowRight => &["M5 12h14", "m12 5 7 7-7 7"],
            IconName::ArrowUp => &["m5 12 7-7 7 7", "M12 19V5"],
            IconName::Calendar => &[
                "M8 2v4",
                "M16 2v4",
                "M5 4h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z",
                "M3 10h18",
            ],
            IconName::Check => &["M20 6 9 17l-5-5"],
            IconName::ChevronDown => &["m6 9 6 6 6-6"],
            IconName::ChevronLeft => &["m15 18-6-6 6-6"],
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
            IconName::Clock => &[
                "M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0",
                "M12 6v6l4 2",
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
            IconName::Database => &[
                "M3 5a9 3 0 1 0 18 0a9 3 0 1 0-18 0",
                "M3 5V19A9 3 0 0 0 21 19V5",
                "M3 12A9 3 0 0 0 21 12",
            ],
            IconName::Download => &[
                "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4",
                "m7 10 5 5 5-5",
                "M12 15V3",
            ],
            IconName::Film => &[
                "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z",
                "M7 3v18",
                "M17 3v18",
                "M3 7.5h4",
                "M3 12h18",
                "M3 16.5h4",
                "M17 7.5h4",
                "M17 16.5h4",
            ],
            IconName::Gauge => &[
                "m12 14 4-4",
                "M3.34 19a10 10 0 1 1 17.32 0",
            ],
            IconName::GitMerge => &[
                "M15 18a3 3 0 1 0 6 0a3 3 0 1 0-6 0",
                "M3 6a3 3 0 1 0 6 0a3 3 0 1 0-6 0",
                "M6 21V9a9 9 0 0 0 9 9",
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
            IconName::Image => &[
                "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z",
                "M7 9a2 2 0 1 0 4 0a2 2 0 1 0-4 0",
                "m21 15-3.09-3.09a2 2 0 0 0-2.82 0L6 21",
            ],
            IconName::Info => &[
                "M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0",
                "M12 16v-4",
                "M12 8h.01",
            ],
            IconName::Layers => &[
                "m12 2 10 5-10 5L2 7l10-5z",
                "m2 17 10 5 10-5",
                "M2 12l10 5 10-5",
            ],
            IconName::List => &[
                "M8 6h13",
                "M8 12h13",
                "M8 18h13",
                "M3 6h.01",
                "M3 12h.01",
                "M3 18h.01",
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
            IconName::Music => &[
                "M9 18V5l12-2v13",
                "M3 18a3 3 0 1 0 6 0a3 3 0 1 0-6 0",
                "M15 16a3 3 0 1 0 6 0a3 3 0 1 0-6 0",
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
            IconName::Send => &["m22 2-7 20-4-9-9-4 20-7z"],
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
            IconName::Tv => &[
                "M4 7h16a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V9a2 2 0 0 1 2-2z",
                "m17 2-5 5-5-5",
            ],
            IconName::Upload => &[
                "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4",
                "m17 8-5-5-5 5",
                "M12 3v12",
            ],
            IconName::Users => &[
                "M16 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2",
                "M5 7a4 4 0 1 0 8 0a4 4 0 1 0-8 0",
                "M22 21v-2a4 4 0 0 0-3-3.87",
                "M16 3.13a4 4 0 0 1 0 7.75",
            ],
            IconName::Wifi => &[
                "M12 20h.01",
                "M2 8.82a15 15 0 0 1 20 0",
                "M5 12.859a10 10 0 0 1 14 0",
                "M8.5 16.429a5 5 0 0 1 7 0",
            ],
            IconName::X => &["M18 6 6 18", "m6 6 12 12"],
            // Svc/Mkt v2 additions
            IconName::Play => &["M6 3l14 9-14 9V3z"],
            IconName::Pause => &["M8 4h3v16H8z", "M14 4h3v16h-3z"],
            IconName::Square => &[
                "M7 5h10a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2z",
            ],
            IconName::RotateCw => &[
                "M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8",
                "M21 3v5h-5",
            ],
            IconName::ExternalLink => &[
                "M15 3h6v6",
                "M10 14 21 3",
                "M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6",
            ],
            IconName::FileText => &[
                "M14.5 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7.5L14.5 2z",
                "M14 2v6h6",
                "M16 13H8",
                "M16 17H8",
                "M10 9H8",
            ],
            IconName::Key => &[
                "M2 15.5a5.5 5.5 0 1 0 11 0a5.5 5.5 0 1 0-11 0",
                "m21 2-9.6 9.6",
                "M15.5 7.5l3 3L22 7l-3-3",
            ],
            IconName::Globe => &[
                "M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0",
                "M2 12h20",
                "M12 2a15.3 15.3 0 0 1 4 10 15.3 15.3 0 0 1-4 10 15.3 15.3 0 0 1-4-10 15.3 15.3 0 0 1 4-10z",
            ],
            IconName::Power => &["M18.36 6.64a9 9 0 1 1-12.73 0", "M12 2v10"],
            IconName::Wrench => &[
                "M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z",
            ],
            IconName::Settings => &[
                "M9 12a3 3 0 1 0 6 0a3 3 0 1 0-6 0",
                "M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06A1.65 1.65 0 0 0 4.68 15a1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06A1.65 1.65 0 0 0 9 4.68a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06A1.65 1.65 0 0 0 19.4 9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z",
            ],
            IconName::Package => &[
                "m7.5 4.27 9 5.15",
                "M21 8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16z",
                "m3.3 7 8.7 5 8.7-5",
                "M12 22V12",
            ],
            IconName::Puzzle => &[
                "M15.39 4.39a1 1 0 0 0 1.68-.474 2.5 2.5 0 1 1 3.014 3.015 1 1 0 0 0-.474 1.68l1.683 1.682a2.414 2.414 0 0 1 0 3.414L19.61 15.39a1 1 0 0 1-1.68-.474 2.5 2.5 0 1 0-3.014 3.015 1 1 0 0 1 .474 1.68l-1.683 1.682a2.414 2.414 0 0 1-3.414 0L8.61 19.61a1 1 0 0 0-1.68.474 2.5 2.5 0 1 1-3.014-3.015 1 1 0 0 0 .474-1.68l-1.683-1.682a2.414 2.414 0 0 1 0-3.414L4.39 8.61a1 1 0 0 1 1.68.474 2.5 2.5 0 1 0 3.014-3.015 1 1 0 0 1-.474-1.68l1.683-1.682a2.414 2.414 0 0 1 3.414 0z",
            ],
            IconName::CircleArrowUp => &[
                "M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0",
                "m16 12-4-4-4 4",
                "M12 16V8",
            ],
            IconName::Store => &[
                "m2 7 4.41-4.41A2 2 0 0 1 7.83 2h8.34a2 2 0 0 1 1.42.59L22 7",
                "M4 12v8a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-8",
                "M2 7h20v3a2 2 0 0 1-2 2 2.7 2.7 0 0 1-1.59-.63.7.7 0 0 0-.82 0A2.7 2.7 0 0 1 16 12a2.7 2.7 0 0 1-1.59-.63.7.7 0 0 0-.82 0A2.7 2.7 0 0 1 12 12a2.7 2.7 0 0 1-1.59-.63.7.7 0 0 0-.82 0A2.7 2.7 0 0 1 8 12a2.7 2.7 0 0 1-1.59-.63.7.7 0 0 0-.82 0A2.7 2.7 0 0 1 4 12a2 2 0 0 1-2-2V7",
            ],
            IconName::Eye => &[
                "M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0",
                "M9 12a3 3 0 1 0 6 0a3 3 0 1 0-6 0",
            ],
            IconName::EyeOff => &[
                "M10.733 5.076a10.744 10.744 0 0 1 11.205 6.575 1 1 0 0 1 0 .696 10.747 10.747 0 0 1-1.444 2.49",
                "M14.084 14.158a3 3 0 0 1-4.242-4.242",
                "M17.479 17.499a10.75 10.75 0 0 1-15.417-5.151 1 1 0 0 1 0-.696 10.75 10.75 0 0 1 4.446-5.143",
                "m2 2 20 20",
            ],
            // Network & Cluster v2 additions
            IconName::Filter => &["M22 3H2l8 9.46V19l4 2v-8.54L22 3z"],
            IconName::GlobeArc => &[
                "M2 12a10 10 0 1 0 20 0a10 10 0 1 0-20 0",
                "M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20",
                "M2 12h20",
            ],
            IconName::KeyRounded => &[
                "m15.5 7.5 2.3 2.3a1 1 0 0 0 1.4 0l2.1-2.1a1 1 0 0 0 0-1.4L19 4",
                "m21 2-9.6 9.6",
                "M2 15.5a5.5 5.5 0 1 0 11 0a5.5 5.5 0 1 0-11 0",
            ],
            IconName::Laptop => &[
                "M20 16V7a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v9m16 0H4m16 0 1.28 2.55a1 1 0 0 1-.9 1.45H3.62a1 1 0 0 1-.9-1.45L4 16",
            ],
            IconName::LayersRounded => &[
                "M12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83z",
                "M2 12a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 12",
                "M2 17a1 1 0 0 0 .58.91l8.6 3.91a2 2 0 0 0 1.65 0l8.58-3.9A1 1 0 0 0 22 17",
            ],
            IconName::Link => &[
                "M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71",
                "M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71",
            ],
            IconName::ListChecks => &[
                "m3 17 2 2 4-4",
                "m3 7 2 2 4-4",
                "M13 6h8",
                "M13 12h8",
                "M13 18h8",
            ],
            IconName::Network => &[
                "M17 16h4a1 1 0 0 1 1 1v4a1 1 0 0 1-1 1h-4a1 1 0 0 1-1-1v-4a1 1 0 0 1 1-1z",
                "M3 16h4a1 1 0 0 1 1 1v4a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1v-4a1 1 0 0 1 1-1z",
                "M10 2h4a1 1 0 0 1 1 1v4a1 1 0 0 1-1 1h-4a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1z",
                "M5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3",
                "M12 12V8",
            ],
            IconName::Pencil => &[
                "M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z",
                "m15 5 4 4",
            ],
            IconName::QrCode => &[
                "M4 3h3a1 1 0 0 1 1 1v3a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z",
                "M17 3h3a1 1 0 0 1 1 1v3a1 1 0 0 1-1 1h-3a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z",
                "M4 16h3a1 1 0 0 1 1 1v3a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1v-3a1 1 0 0 1 1-1z",
                "M21 16h-3a2 2 0 0 0-2 2v3",
                "M21 21v.01",
                "M12 7v3a2 2 0 0 1-2 2H7",
                "M3 12h.01",
                "M12 3h.01",
                "M12 16v.01",
                "M16 12h1",
                "M21 12v.01",
                "M12 21v-1",
            ],
            IconName::Route => &[
                "M3 19a3 3 0 1 0 6 0a3 3 0 1 0-6 0",
                "M9 19h8.5a3.5 3.5 0 0 0 0-7h-11a3.5 3.5 0 0 1 0-7H15",
                "M15 5a3 3 0 1 0 6 0a3 3 0 1 0-6 0",
            ],
            IconName::Shield => &[
                "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z",
            ],
            IconName::Smartphone => &[
                "M7 2h10a2 2 0 0 1 2 2v16a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2z",
                "M12 18h.01",
            ],
            IconName::Stethoscope => &[
                "M11 2v2",
                "M5 2v2",
                "M5 3H4a2 2 0 0 0-2 2v4a6 6 0 0 0 12 0V5a2 2 0 0 0-2-2h-1",
                "M8 15a6 6 0 0 0 12 0v-3",
                "M18 10a2 2 0 1 0 4 0a2 2 0 1 0-4 0",
            ],
            IconName::TriangleAlert => &[
                "m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3",
                "M12 9v4",
                "M12 17h.01",
            ],
            IconName::Bell => &[
                "M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9",
                "M10.3 21a1.94 1.94 0 0 0 3.4 0",
            ],
            IconName::Folder => &["M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"],
            IconName::KeyRound => &[
                "M2.586 17.414A2 2 0 0 0 2 18.828V21a1 1 0 0 0 1 1h3a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h1a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1h.172a2 2 0 0 0 1.414-.586l.814-.814a6.5 6.5 0 1 0-4-4z",
                "M16 7.5a.5.5 0 1 0 1 0a.5.5 0 1 0-1 0",
            ],
            IconName::Mail => &[
                "M4 4h16a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2z",
                "m22 7-8.97 5.7a1.94 1.94 0 0 1-2.06 0L2 7",
            ],
            IconName::Palette => &[
                "M13 6.5a.5.5 0 1 0 1 0a.5.5 0 1 0-1 0",
                "M17 10.5a.5.5 0 1 0 1 0a.5.5 0 1 0-1 0",
                "M8 7.5a.5.5 0 1 0 1 0a.5.5 0 1 0-1 0",
                "M6 12.5a.5.5 0 1 0 1 0a.5.5 0 1 0-1 0",
                "M12 2C6.5 2 2 6.5 2 12s4.5 10 10 10c.926 0 1.648-.746 1.648-1.688 0-.437-.18-.835-.437-1.125-.29-.289-.438-.652-.438-1.125a1.64 1.64 0 0 1 1.668-1.668h1.996c3.051 0 5.555-2.503 5.555-5.554C21.965 6.012 17.461 2 12 2z",
            ],
            IconName::Tag => &[
                "M12.586 2.586A2 2 0 0 0 11.172 2H4a2 2 0 0 0-2 2v7.172a2 2 0 0 0 .586 1.414l8.704 8.704a2.426 2.426 0 0 0 3.42 0l6.58-6.58a2.426 2.426 0 0 0 0-3.42z",
                "M7 7.5a.5.5 0 1 0 1 0a.5.5 0 1 0-1 0",
            ],
            IconName::Webhook => &[
                "M18 16.98h-5.99c-1.1 0-1.95.94-2.48 1.9A4 4 0 0 1 2 17c.01-.7.2-1.4.57-2",
                "m6 17 3.13-5.78c.53-.97.1-2.18-.5-3.1a4 4 0 1 1 6.89-4.06",
                "m12 6 3.13 5.73C15.66 12.7 16.9 13 18 13a4 4 0 0 1 0 8",
            ],
            // Users / Quotas / Audit v2 additions
            IconName::ArrowDown => &["M12 5v14", "m19 12-7 7-7-7"],
            IconName::ClipboardList => &[
                "M9 2h6a1 1 0 0 1 1 1v2a1 1 0 0 1-1 1H9a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1z",
                "M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2",
                "M12 11h4",
                "M12 16h4",
                "M8 11h.01",
                "M8 16h.01",
            ],
            IconName::LogIn => &[
                "M15 3h4a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2h-4",
                "m10 17 5-5-5-5",
                "M15 12H3",
            ],
            IconName::Pen => &["M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"],
            IconName::PieChart => &[
                "M21.21 15.89A10 10 0 1 1 8 2.83",
                "M22 12A10 10 0 0 0 12 2v10z",
            ],
            IconName::ScrollText => &[
                "M15 12h-5",
                "M15 8h-5",
                "M19 17V5a2 2 0 0 0-2-2H4",
                "M8 21h12a2 2 0 0 0 2-2v-1a1 1 0 0 0-1-1H11a1 1 0 0 0-1 1v1a2 2 0 1 1-4 0V5a2 2 0 1 0-4 0v2a1 1 0 0 0 1 1h3",
            ],
            IconName::Trash2 => &[
                "M3 6h18",
                "M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6",
                "M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2",
                "M10 11v6",
                "M14 11v6",
            ],
            IconName::User => &[
                "M19 21v-2a4 4 0 0 0-4-4H9a4 4 0 0 0-4 4v2",
                "M8 7a4 4 0 1 0 8 0a4 4 0 1 0-8 0",
            ],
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
