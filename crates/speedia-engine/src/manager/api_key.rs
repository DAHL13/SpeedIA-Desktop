use crate::EngineError;

/// Ephemeral 256-bit API key generated per `llama-server` session (SPD-01).
/// Always prints `[REDACTED]` in `Debug` and `Display`.
#[derive(Clone)]
pub(super) struct EngineApiKey(String);

impl EngineApiKey {
    pub(super) fn generate() -> Result<Self, EngineError> {
        let mut raw = [0_u8; 32];
        getrandom::fill(&mut raw).map_err(|err| {
            EngineError::Runtime(format!("OS cryptographic RNG unavailable: {err}"))
        })?;
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut hex = String::with_capacity(64);
        for b in raw {
            hex.push(HEX[usize::from(b >> 4)] as char);
            hex.push(HEX[usize::from(b & 0x0f)] as char);
        }
        Ok(Self(hex))
    }

    pub(super) fn expose_secret(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for EngineApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl std::fmt::Display for EngineApiKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[REDACTED]")
    }
}

pub(super) const REDACTED_API_KEY_PLACEHOLDER: &str = "[REDACTED]";

pub(super) fn append_api_key_args(
    base_args: &[String],
    api_key: Option<&EngineApiKey>,
) -> (Vec<String>, Vec<String>) {
    let mut spawn_args = base_args.to_vec();
    let mut display_args = base_args.to_vec();
    if let Some(key) = api_key {
        spawn_args.push("--api-key".to_owned());
        spawn_args.push(key.expose_secret().to_owned());
        display_args.push("--api-key".to_owned());
        display_args.push(REDACTED_API_KEY_PLACEHOLDER.to_owned());
    }
    (spawn_args, display_args)
}

pub(super) fn materialize_redacted_api_key_args(
    display_args: &[String],
    api_key: Option<&EngineApiKey>,
) -> Vec<String> {
    let mut out = Vec::with_capacity(display_args.len());
    let mut iter = display_args.iter();
    while let Some(arg) = iter.next() {
        out.push(arg.clone());
        if arg == "--api-key"
            && let Some(val) = iter.next()
        {
            if val == REDACTED_API_KEY_PLACEHOLDER
                && let Some(key) = api_key
            {
                out.push(key.expose_secret().to_owned());
            } else {
                out.push(val.clone());
            }
        }
    }
    out
}
