use std::fmt;

/// A delivery channel as stored, with its config as JSON text.
#[derive(Clone)]
pub struct StoredChannel {
    pub id: i64,
    pub name: String,
    pub channel_type: String,
    /// Holds webhook URLs and tokens, so `Debug` does not print it.
    pub config: String,
    pub enabled: bool,
    pub created_at: String,
}

impl fmt::Debug for StoredChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredChannel")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("channel_type", &self.channel_type)
            .field("config", &"[redacted]")
            .field("enabled", &self.enabled)
            .field("created_at", &self.created_at)
            .finish()
    }
}
