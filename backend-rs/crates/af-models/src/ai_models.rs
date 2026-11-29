//! Cloud text models offered by FlowAI.

pub const DEFAULT_GEMINI: &str = "gemini-4-argon";
pub const DEFAULT_OPENAI: &str = "gpt-6.2-sol";
pub const DEFAULT_CLAUDE: &str = "claude-sonnet-5-5";

pub const CLOUD_PRESETS: &[&str] = &[
    DEFAULT_GEMINI,
    "gemini-4-carbon",
    "gemini-4-neon",
    "gemini-4-hydrogen",
    "gemini-3.8-flash",
    DEFAULT_OPENAI,
    "gpt-6.2-astra",
    "gpt-6.1-terra",
    "gpt-6-luna",
    "chat-latest",
    DEFAULT_CLAUDE,
    "claude-fable-5-2",
    "claude-opus-5-5",
    "claude-haiku-5-5",
];
