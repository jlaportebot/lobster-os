//! Shell variables.

use crate::shell::prelude::*;

/// A single environment variable entry
pub(in crate::shell) struct EnvVar {
    name: [u8; MAX_ENV_NAME],
    name_len: usize,
    value: [u8; MAX_ENV_VALUE],
    value_len: usize,
    pub(in crate::shell) exported: bool,
}

impl EnvVar {
    const fn new() -> Self {
        Self {
            name: [0; MAX_ENV_NAME],
            name_len: 0,
            value: [0; MAX_ENV_VALUE],
            value_len: 0,
            exported: false,
        }
    }

    fn set_name(&mut self, s: &str) {
        self.name_len = s.len().min(MAX_ENV_NAME);
        self.name[..self.name_len].copy_from_slice(&s.as_bytes()[..self.name_len]);
    }

    fn set_value(&mut self, s: &str) {
        self.value_len = s.len().min(MAX_ENV_VALUE);
        self.value[..self.value_len].copy_from_slice(&s.as_bytes()[..self.value_len]);
    }

    pub(in crate::shell) fn name_str(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("")
    }

    pub(in crate::shell) fn value_str(&self) -> &str {
        core::str::from_utf8(&self.value[..self.value_len]).unwrap_or("")
    }
}

/// Global environment variable table
pub(in crate::shell) static mut ENV_TABLE: [EnvVar; MAX_ENV] = [const { EnvVar::new() }; MAX_ENV];

pub(in crate::shell) static mut ENV_COUNT: usize = 0;

/// Set an environment variable.
///
/// # Errors
/// Why it was not stored; a shortened name or value is never stored.
pub(in crate::shell) fn env_set(name: &str, value: &str) -> Result<(), String> {
    if name.len() > MAX_ENV_NAME {
        let len = name.len();
        return Err(alloc::format!(
            "variable name too long ({len} bytes, limit {MAX_ENV_NAME})"
        ));
    }
    if value.len() > MAX_ENV_VALUE {
        return Err(crate::cmdline::LineError::TooLong(value.len()).to_string());
    }
    if name.is_empty() {
        return Err(String::from("variable name is empty"));
    }
    // SAFETY: the shell runs only from the single-core main loop.
    unsafe {
        for i in 0..ENV_COUNT {
            if ENV_TABLE[i].name_str() == name {
                ENV_TABLE[i].set_value(value);
                return Ok(());
            }
        }
        if ENV_COUNT == MAX_ENV {
            return Err(alloc::format!("too many variables (limit {MAX_ENV})"));
        }
        ENV_TABLE[ENV_COUNT].set_name(name);
        ENV_TABLE[ENV_COUNT].set_value(value);
        ENV_COUNT += 1;
    }
    Ok(())
}

/// Get an environment variable's value
pub(in crate::shell) fn env_get(name: &str) -> Option<&'static str> {
    unsafe {
        for i in 0..ENV_COUNT {
            if ENV_TABLE[i].name_str() == name {
                return Some(ENV_TABLE[i].value_str());
            }
        }
    }
    None
}

/// Unset an environment variable
pub(in crate::shell) fn env_unset(name: &str) {
    unsafe {
        for i in 0..ENV_COUNT {
            if ENV_TABLE[i].name_str() == name {
                // Shift remaining entries down
                for j in i..ENV_COUNT - 1 {
                    ENV_TABLE[j] = core::mem::replace(&mut ENV_TABLE[j + 1], EnvVar::new());
                }
                ENV_COUNT -= 1;
                return;
            }
        }
    }
}

/// Mark an env var as exported
pub(in crate::shell) fn env_export(name: &str) {
    unsafe {
        for i in 0..ENV_COUNT {
            if ENV_TABLE[i].name_str() == name {
                ENV_TABLE[i].exported = true;
                return;
            }
        }
    }
}
