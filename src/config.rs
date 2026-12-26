use serde::Deserialize;
use tracing::warn;

// Unknown keys are an error: a typo in `lockdown` must not start a public server
#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_bind")]
    pub bind: String,
    #[serde(default = "default_prefix")]
    pub prefix: String,
    #[serde(default = "default_max_ttl_secs")]
    pub max_ttl_secs: u64,
    #[serde(default = "default_default_ttl_mins")]
    pub default_ttl_mins: u64,
    #[serde(default = "default_max_size")]
    pub max_size: usize,
    #[serde(default = "default_max_pastes")]
    pub max_pastes: usize,
    #[serde(default = "default_max_image_size")]
    pub max_image_size: usize,
    #[serde(default = "default_lockdown")]
    pub lockdown: bool,
    #[serde(default = "default_user")]
    pub user: String,
    #[serde(default = "default_password")]
    pub password: String,
    /// Longest a login can last, however active it is.
    #[serde(default = "default_session_ttl_secs")]
    pub session_ttl_secs: u64,
    /// A login ends after this long without activity.
    #[serde(default = "default_session_idle_mins")]
    pub session_idle_mins: u64,
    /// Memory for all pastes together, including uploads in progress.
    #[serde(default = "default_max_total_bytes")]
    pub max_total_bytes: usize,
    /// Mark the session cookie Secure. When unset, follow X-Forwarded-Proto.
    #[serde(default)]
    pub cookie_secure: Option<bool>,
    /// No longer used; accepted so that existing config files keep working.
    #[serde(default)]
    pub secret: Option<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            bind: default_bind(),
            prefix: default_prefix(),
            max_ttl_secs: default_max_ttl_secs(),
            default_ttl_mins: default_default_ttl_mins(),
            max_size: default_max_size(),
            max_pastes: default_max_pastes(),
            max_image_size: default_max_image_size(),
            lockdown: default_lockdown(),
            user: default_user(),
            password: default_password(),
            session_ttl_secs: default_session_ttl_secs(),
            session_idle_mins: default_session_idle_mins(),
            max_total_bytes: default_max_total_bytes(),
            cookie_secure: None,
            secret: None,
        }
    }
}

fn default_bind() -> String {
    "0.0.0.0:3000".to_string()
}
fn default_prefix() -> String {
    String::new()
}
fn default_max_ttl_secs() -> u64 {
    86400
}
fn default_default_ttl_mins() -> u64 {
    15
}
fn default_max_size() -> usize {
    8_388_608
}
fn default_max_pastes() -> usize {
    512
}
fn default_max_image_size() -> usize {
    20_971_520
}
fn default_lockdown() -> bool {
    false
}
fn default_user() -> String {
    "user".to_string()
}
fn default_password() -> String {
    "pass".to_string()
}
fn default_session_idle_mins() -> u64 {
    30
}
fn default_max_total_bytes() -> usize {
    64 * 1024 * 1024
}
fn default_session_ttl_secs() -> u64 {
    8 * 3600
}

pub fn load(path: &str) -> Result<Config, String> {
    let s = std::fs::read_to_string(path)
        .map_err(|e| format!("config file not found: {path}: {e}"))?;
    let mut config: Config = toml::from_str(&s)
        .map_err(|e| format!("failed to parse config {path}: {e}"))?;

    normalize_prefix(&mut config);
    config.validate()?;

    if config.lockdown && config.user == "user" && config.password == "pass" {
        warn!("lockdown enabled but using default credentials (user:pass); set user and password in paste.toml");
    }
    if config.secret.is_some() {
        warn!("`secret` is no longer used and can be removed from the config");
    }

    Ok(config)
}

impl Config {
    /// Largest request body worth reading: one full paste plus form overhead.
    pub fn max_body(&self) -> usize {
        self.max_size.max(self.max_image_size).saturating_add(16 * 1024)
    }

    /// Slots and memory that anonymous visitors may fill. The rest is kept
    /// free so that a flood of public pastes can't lock out logged-in use.
    pub fn anonymous_pastes(&self) -> usize {
        self.max_pastes - self.max_pastes / 8
    }

    pub fn anonymous_bytes(&self) -> usize {
        self.max_total_bytes - self.max_total_bytes / 4
    }

    pub fn max_ttl_mins(&self) -> u64 {
        self.max_ttl_secs / 60
    }

    fn validate(&self) -> Result<(), String> {
        if self.max_ttl_secs < 60 || self.max_ttl_secs > 366 * 86400 {
            return Err("max_ttl_secs must be between 60 and 31622400 (366 days)".into());
        }
        if self.default_ttl_mins == 0 || self.default_ttl_mins > self.max_ttl_mins() {
            return Err("default_ttl_mins must be at least 1 and within max_ttl_secs".into());
        }
        if self.anonymous_bytes() < self.max_body() {
            return Err(format!(
                "max_total_bytes is too small: three quarters of it must hold one paste of {} bytes",
                self.max_body()
            ));
        }
        if self.max_pastes == 0 {
            return Err("max_pastes must be at least 1".into());
        }
        if self.prefix.contains(|c: char| !(c.is_ascii_alphanumeric() || "/-_.~".contains(c))) || self.prefix.contains("//") {
            return Err(format!("prefix {:?} is not a plain URL path", self.prefix));
        }
        Ok(())
    }
}

fn normalize_prefix(config: &mut Config) {
    let path = config.prefix.trim_matches('/');
    config.prefix = if path.is_empty() { String::new() } else { format!("/{path}") };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults() {
        let config = Config::default();
        assert_eq!(config.bind, "0.0.0.0:3000");
        assert_eq!(config.prefix, "");
        assert_eq!(config.max_ttl_secs, 86400);
        assert_eq!(config.default_ttl_mins, 15);
        assert_eq!(config.max_size, 8_388_608);
        assert_eq!(config.max_pastes, 512);
        assert!(!config.lockdown);
        assert_eq!(config.user, "user");
        assert_eq!(config.password, "pass");
        assert_eq!(config.session_ttl_secs, 28800);
        assert_eq!(config.session_idle_mins, 30);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn config_from_toml() {
        let toml = r#"
bind = "0.0.0.0:8080"
prefix = "/paste"
max_ttl_secs = 120
default_ttl_mins = 60
max_size = 2048
max_pastes = 10
user = "root"
password = "pass123"
"#;
        let config: Config = toml::from_str(toml).unwrap();
        assert_eq!(config.bind, "0.0.0.0:8080");
        assert_eq!(config.prefix, "/paste");
        assert_eq!(config.max_ttl_secs, 120);
        assert_eq!(config.default_ttl_mins, 60);
        assert_eq!(config.max_size, 2048);
        assert_eq!(config.max_pastes, 10);
        assert!(!config.lockdown);
        assert_eq!(config.user, "root");
        assert_eq!(config.password, "pass123");
    }

    #[test]
    fn config_partial_toml_uses_defaults() {
        let toml = r#"bind = "0.0.0.0:9999""#;
        let config: Config = toml::from_str(toml).unwrap();
        assert_eq!(config.bind, "0.0.0.0:9999");
        assert_eq!(config.prefix, "");
        assert_eq!(config.max_ttl_secs, 86400);
        assert_eq!(config.default_ttl_mins, 15);
        assert_eq!(config.max_size, 8_388_608);
        assert_eq!(config.max_pastes, 512);
        assert_eq!(config.max_image_size, 20_971_520);
        assert_eq!(config.user, "user");
        assert_eq!(config.password, "pass");
    }

    #[test]
    fn prefix_normalization() {
        for (given, want) in [("paste", "/paste"), ("/paste/", "/paste"), ("//paste//", "/paste"), ("", ""), ("/", ""), ("/a/b/", "/a/b")] {
            let mut config = Config { prefix: given.to_string(), ..Config::default() };
            normalize_prefix(&mut config);
            assert_eq!(config.prefix, want);
        }
    }

    #[test]
    fn unknown_keys_are_rejected_but_the_old_secret_is_not() {
        assert!(toml::from_str::<Config>("lockdwon = true").is_err());
        assert!(toml::from_str::<Config>("secret = \"x\"").is_ok());
    }

    #[test]
    fn impossible_settings_are_rejected() {
        let bad = |f: fn(&mut Config)| {
            let mut c = Config::default();
            f(&mut c);
            c.validate().is_err()
        };
        assert!(bad(|c| c.default_ttl_mins = 5000));
        assert!(bad(|c| c.default_ttl_mins = 0));
        assert!(bad(|c| c.max_ttl_secs = u64::MAX));
        assert!(bad(|c| c.max_total_bytes = 1024));
        assert!(bad(|c| c.max_pastes = 0));
        assert!(bad(|c| c.prefix = "/a\"b".into()));
    }

    #[test]
    fn example_config_is_valid() {
        let mut config: Config = toml::from_str(include_str!("../paste.example.toml")).unwrap();
        normalize_prefix(&mut config);
        config.validate().unwrap();
    }
}
