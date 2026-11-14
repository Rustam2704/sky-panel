//! Live `pactl`/`wpctl` and saved-switch adapter for `audiomenu.py`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::AudioBus;

pub struct SystemAudioBus;

impl SystemAudioBus {
    /// Construct without touching the filesystem or sound server.
    pub fn new() -> Self { Self }

    fn state_path(name: &str) -> Result<PathBuf, String> {
        let home = std::env::var_os("HOME").ok_or_else(|| "HOME is unset".to_string())?;
        Ok(PathBuf::from(home).join(".config/sky-desktop").join(name))
    }

    fn read_state(name: &str, missing_value: bool) -> Result<bool, String> {
        let path = Self::state_path(name)?;
        Self::read_state_at(&path, name, missing_value)
    }

    fn read_state_at(path: &Path, name: &str, missing_value: bool) -> Result<bool, String> {
        match fs::read_to_string(path) {
            Ok(value) => Ok(if name == "keysound" { value.trim() != "off" } else { value.trim() == "on" }),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(missing_value),
            Err(error) => Err(error.to_string()),
        }
    }

    fn write_state(name: &str, on: bool) -> Result<(), String> {
        let path = Self::state_path(name)?;
        Self::write_state_at(&path, on)
    }

    fn write_state_at(path: &Path, on: bool) -> Result<(), String> {
        let parent = path.parent().ok_or_else(|| "invalid state path".to_string())?;
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, if on { "on" } else { "off" }).map_err(|error| error.to_string())?;
        fs::rename(tmp, path).map_err(|error| error.to_string())
    }
}

impl Default for SystemAudioBus { fn default() -> Self { Self::new() } }

impl AudioBus for SystemAudioBus {
    fn run(&self, program: &str, args: &[&str]) -> Result<String, String> {
        // `pactl`/`run_command`: GNU timeout imposes the original three-second limit.
        let output = Command::new("timeout").args(["-s", "KILL", "3s", program]).args(args)
            .stdin(Stdio::null()).output().map_err(|error| error.to_string())?;
        if !output.status.success() {
            return Err(format!("{program} exited with {}: {}", output.status, String::from_utf8_lossy(&output.stderr).trim()));
        }
        String::from_utf8(output.stdout).map_err(|error| error.to_string())
    }

    fn read_keysound(&self) -> Result<bool, String> { Self::read_state("keysound", true) }
    fn read_echo(&self) -> Result<bool, String> { Self::read_state("echo-cancel", false) }
    fn write_keysound(&self, on: bool) -> Result<(), String> { Self::write_state("keysound", on) }
    fn write_echo(&self, on: bool) -> Result<(), String> { Self::write_state("echo-cancel", on) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_switch_defaults_values_and_atomic_write() {
        let dir = std::env::temp_dir().join(format!("sky-panel-audio-menu-{}-{:?}", std::process::id(), std::thread::current().id()));
        fs::create_dir_all(&dir).unwrap();
        let keysound = dir.join("keysound");
        let echo = dir.join("echo-cancel");
        assert_eq!(SystemAudioBus::read_state_at(&keysound, "keysound", true).unwrap(), true);
        assert_eq!(SystemAudioBus::read_state_at(&echo, "echo-cancel", false).unwrap(), false);
        SystemAudioBus::write_state_at(&keysound, false).unwrap();
        assert_eq!(fs::read_to_string(&keysound).unwrap(), "off");
        assert_eq!(SystemAudioBus::read_state_at(&keysound, "keysound", true).unwrap(), false);
        SystemAudioBus::write_state_at(&keysound, true).unwrap();
        SystemAudioBus::write_state_at(&echo, true).unwrap();
        assert_eq!(SystemAudioBus::read_state_at(&keysound, "keysound", true).unwrap(), true);
        assert_eq!(SystemAudioBus::read_state_at(&echo, "echo-cancel", false).unwrap(), true);
        assert!(!keysound.with_extension("tmp").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
