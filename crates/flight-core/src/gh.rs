use crate::{actions::ActionError, process};
use std::{
    ffi::OsString,
    path::Path,
    process::Command,
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};
pub const GH_TIME_LIMIT: Duration = Duration::from_secs(120);
pub const GH_JSON_MAX_BYTES: usize = 2_097_152;
pub struct Gh<'a> {
    env: &'a dyn Fn(&str) -> Option<OsString>,
    limit: Duration,
    cancel: Option<&'a AtomicBool>,
}
pub(crate) struct GhOutput {
    pub(crate) output: Vec<u8>,
    pub(crate) exit_code: Option<i32>,
    pub(crate) stop: Option<process::Stop>,
}
impl<'a> Gh<'a> {
    pub fn new(env: &'a dyn Fn(&str) -> Option<OsString>, limit: Duration) -> Self {
        Self {
            env,
            limit,
            cancel: None,
        }
    }
    pub fn with_cancel(
        env: &'a dyn Fn(&str) -> Option<OsString>,
        limit: Duration,
        cancel: &'a AtomicBool,
    ) -> Self {
        Self {
            env,
            limit,
            cancel: Some(cancel),
        }
    }
    pub(crate) fn call_with_cache(
        &self,
        args: &[&str],
        input: Vec<u8>,
        max_output: usize,
        cache: &Path,
    ) -> Result<GhOutput, ActionError> {
        self.call_inner(args, input, max_output, Some(cache))
    }
    pub(crate) fn call(
        &self,
        args: &[&str],
        input: Vec<u8>,
        max_output: usize,
    ) -> Result<GhOutput, ActionError> {
        self.call_inner(args, input, max_output, None)
    }
    fn call_inner(
        &self,
        args: &[&str],
        input: Vec<u8>,
        max_output: usize,
        cache: Option<&Path>,
    ) -> Result<GhOutput, ActionError> {
        let mut command = Command::new("gh");
        command.args(args).env_clear().current_dir("/");
        for name in [
            "PATH",
            "HOME",
            "USER",
            "LOGNAME",
            "LANG",
            "TMPDIR",
            "XDG_CONFIG_HOME",
            "GH_CONFIG_DIR",
        ]
        .into_iter()
        .chain(
            ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"]
                .into_iter()
                .filter(|_| cfg!(target_os = "linux")),
        ) {
            if let Some(value) = (self.env)(name) {
                command.env(name, value);
            }
        }
        if let Some(cache) = cache {
            command.env("XDG_CACHE_HOME", cache);
        }
        for (name, value) in [
            ("GH_PROMPT_DISABLED", "1"),
            ("GH_PAGER", "cat"),
            ("NO_COLOR", "1"),
            ("GH_NO_UPDATE_NOTIFIER", "1"),
        ] {
            command.env(name, value);
        }
        let never_cancelled = AtomicBool::new(false);
        let finished = process::run_bounded(
            command,
            input,
            max_output,
            self.limit,
            Instant::now(),
            self.cancel.unwrap_or(&never_cancelled),
        )
        .map_err(|()| ActionError("gh could not be started"))?;
        Ok(GhOutput {
            output: finished.output,
            exit_code: finished.status.and_then(|status| status.code()),
            stop: finished.stop,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashMap, fs, os::unix::fs::PermissionsExt};
    #[test]
    fn cleared_environment_stdin_bounds_and_status() {
        let folder = std::env::temp_dir().join(format!("flight-gh-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let script = folder.join("gh");
        fs::write(&script, "#!/bin/sh\n/usr/bin/env\n/bin/cat\nexit 3\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let mut source = HashMap::<String, OsString>::new();
        source.insert("PATH".into(), folder.as_os_str().into());
        for name in [
            "HOME",
            "USER",
            "LOGNAME",
            "LANG",
            "TMPDIR",
            "XDG_CONFIG_HOME",
            "GH_CONFIG_DIR",
        ] {
            source.insert(name.into(), "marker".into());
        }
        for name in [
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GH_HOST",
            "GH_REPO",
            "PAGER",
            "FLIGHT_TEST_UNLISTED",
        ] {
            source.insert(name.into(), "forbidden".into());
        }
        let env = |name: &str| source.get(name).cloned();
        let output = Gh::new(&env, Duration::from_secs(2))
            .call(&["pr", "view"], b"stdin-marker".to_vec(), 8192)
            .unwrap();
        assert_eq!(output.exit_code, Some(3));
        assert_eq!(output.stop, None);
        let text = String::from_utf8(output.output).unwrap();
        assert!(text.ends_with("stdin-marker"));
        for name in [
            "HOME",
            "USER",
            "LOGNAME",
            "LANG",
            "TMPDIR",
            "XDG_CONFIG_HOME",
            "GH_CONFIG_DIR",
        ] {
            assert!(text.lines().any(|line| line == format!("{name}=marker")));
        }
        let allowed = [
            "PATH",
            "HOME",
            "USER",
            "LOGNAME",
            "LANG",
            "TMPDIR",
            "XDG_CONFIG_HOME",
            "GH_CONFIG_DIR",
            "GH_PROMPT_DISABLED",
            "GH_PAGER",
            "NO_COLOR",
            "GH_NO_UPDATE_NOTIFIER",
            "PWD",
            "OLDPWD",
            "SHLVL",
            "_",
        ];
        for line in text.lines().filter(|line| line.contains('=')) {
            assert!(allowed.contains(&line.split_once('=').unwrap().0));
        }
        for (name, value) in [
            ("GH_PROMPT_DISABLED", "1"),
            ("GH_PAGER", "cat"),
            ("NO_COLOR", "1"),
            ("GH_NO_UPDATE_NOTIFIER", "1"),
        ] {
            assert!(text.lines().any(|line| line == format!("{name}={value}")));
        }
        let output = Gh::new(&env, Duration::from_secs(2))
            .call(&[], Vec::new(), 2)
            .unwrap();
        assert_eq!(output.stop, Some(process::Stop::TooMuchOutput));
        assert_eq!(output.output.len(), 3);
        fs::write(&script, "#!/bin/sh\n/bin/sleep 60\n").unwrap();
        let started = Instant::now();
        let output = Gh::new(&env, Duration::from_millis(100))
            .call(&[], Vec::new(), 8192)
            .unwrap();
        assert_eq!(output.stop, Some(process::Stop::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(2));
        fs::remove_dir_all(folder).unwrap();
    }
    #[test]
    fn cache_is_explicit_and_plain_call_clears_it() {
        let folder = std::env::temp_dir().join(format!("flight-gh-cache-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        let script = folder.join("gh");
        fs::write(&script, "#!/bin/sh\n/usr/bin/env\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let env = |name: &str| match name {
            "PATH" => Some(folder.as_os_str().into()),
            "XDG_CACHE_HOME" => Some("inherited".into()),
            _ => None,
        };
        let gh = Gh::new(&env, Duration::from_secs(2));
        let output = gh.call_with_cache(&[], Vec::new(), 8192, &folder).unwrap();
        let text = String::from_utf8(output.output).unwrap();
        assert!(
            text.lines()
                .any(|line| line == format!("XDG_CACHE_HOME={}", folder.display()))
        );
        let output = gh.call(&[], Vec::new(), 8192).unwrap();
        let text = String::from_utf8(output.output).unwrap();
        assert!(!text.lines().any(|line| line.starts_with("XDG_CACHE_HOME=")));
        fs::remove_dir_all(folder).unwrap();
    }
    #[test]
    fn shared_cancel_stops_gh_before_its_limit() {
        let folder = std::env::temp_dir().join(format!("flight-gh-cancel-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let script = folder.join("gh");
        fs::write(&script, "#!/bin/sh\n/bin/sleep 60\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let env = |name: &str| (name == "PATH").then(|| folder.as_os_str().to_owned());
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        let output = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            });
            Gh::with_cancel(&env, Duration::from_secs(1), &cancel)
                .call(&[], Vec::new(), 8192)
                .unwrap()
        });
        assert_eq!(output.stop, Some(process::Stop::Stopped));
        assert!(started.elapsed() < Duration::from_millis(800));
        fs::remove_dir_all(folder).unwrap();
    }
    #[test]
    fn spawn_failure_is_fixed_phrase() {
        let env = |_: &str| Some(OsString::from("/nonexistent"));
        let error = Gh::new(&env, Duration::from_secs(1))
            .call(&[], Vec::new(), 2)
            .err()
            .unwrap();
        assert_eq!(error.phrase(), "gh could not be started");
    }
}
