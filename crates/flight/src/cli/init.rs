use super::{Command, show::escape_line, write_output};
use flight_core::{
    config::{CONFIG_FILE_NAME, config_dir, effective_uid, parse_config},
    contract::{is_name, is_repository, is_room_id},
};
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io::{ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
};
const FOLDER: &str = "the config folder is not the person's";
const EXISTS: &str = "a config file already exists; nothing was written";
const WRITE: &str = "the config files could not be written";
const INVALID: &str = "the starter config is not valid";
const ALLOW: &[u8] = b"{\"permissions\":{\"allow\":[\"Read\",\"Grep\",\"Glob\"]}}\n";

pub(super) fn parse(args: &[String]) -> Option<Command> {
    let (mut member, mut room, mut from_host, mut from_name) = (None, None, None, None);
    let mut repos: Vec<String> = Vec::new();
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let value = args.next()?;
        let slot = match flag.as_str() {
            "--member" if is_name(value) => &mut member,
            "--room" if is_room_id(value) => &mut room,
            "--from-host" if is_name(value) => &mut from_host,
            "--from-name" if is_name(value) => &mut from_name,
            "--repo"
                if is_repository(value)
                    && repos.len() < 16
                    && !repos.iter().any(|repo| repo.eq_ignore_ascii_case(value)) =>
            {
                repos.push(value.clone());
                continue;
            }
            _ => return None,
        };
        if slot.replace(value.clone()).is_some() {
            return None;
        }
    }
    if repos.is_empty() {
        return None;
    }
    Some(Command::Init {
        member: member?,
        room: room?,
        from_host: from_host?,
        from_name: from_name?,
        repos,
    })
}

pub fn run(
    member: &str,
    room: &str,
    from_host: &str,
    from_name: &str,
    repos: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    match create(member, room, from_host, from_name, repos) {
        Ok((config, allow)) => {
            write_output(
                stdout,
                &format!(
                    "wrote {config}\nwrote {allow}\nflight check shows what the flight allows.\n"
                ),
            );
            0
        }
        Err(phrase) => {
            write_output(stderr, &format!("flight: {phrase}\n"));
            1
        }
    }
}
fn folder(path: &Path) -> Result<(), &'static str> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .map_err(|_| FOLDER)?;
    let meta = fs::symlink_metadata(path).map_err(|_| FOLDER)?;
    if !meta.is_dir() || meta.uid() != effective_uid() || meta.mode() & 0o077 != 0 {
        return Err(FOLDER);
    }
    Ok(())
}
fn absent(path: &Path) -> Result<(), &'static str> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(EXISTS),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(_) => Err(WRITE),
    }
}
fn quote(value: &str) -> Result<String, &'static str> {
    serde_json::to_string(value).map_err(|_| INVALID)
}
fn create(
    member: &str,
    room: &str,
    from_host: &str,
    from_name: &str,
    repos: &[String],
) -> Result<(String, String), &'static str> {
    let dir = config_dir().map_err(|error| error.phrase())?;
    let config = dir.join(CONFIG_FILE_NAME);
    let allow = dir.join("allow/pr-review.json");
    absent(&config)?;
    absent(&allow)?;
    folder(&dir)?;
    folder(&dir.join("allow"))?;
    let own_path = "the command's own path is unknown";
    let mut command = std::env::current_exe()
        .and_then(fs::canonicalize)
        .map_err(|_| own_path)?;
    command.set_file_name("flight-claude");
    let command = quote(command.to_str().ok_or(own_path)?)?;
    let member = quote(member)?;
    let room = quote(room)?;
    let from_host = quote(from_host)?;
    let from_name = quote(from_name)?;
    let repos = repos
        .iter()
        .map(|repo| quote(repo))
        .collect::<Result<Vec<_>, _>>()?
        .join(", ");
    let text = format!(
        "member = {member}\n\n[[room]]\nid = {room}\n\n[[flight]]\nname = \"PR review\"\nmatch = {{ action = \"pr.review\", room = {room}, from = [{{ host = {from_host}, name = {from_name} }}] }}\nrepos = [{repos}]\ncommand = [{command}]\nallow = \"allow/pr-review.json\"\npost = \"held\"\n"
    );
    parse_config(text.as_bytes()).map_err(|_| INVALID)?;
    write_pair(&allow, &config, text.as_bytes())?;
    Ok((
        escape_line(&config.to_string_lossy()),
        escape_line(&allow.to_string_lossy()),
    ))
}
fn new_file(path: &Path) -> Result<File, &'static str> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|error| {
            if error.kind() == ErrorKind::AlreadyExists {
                EXISTS
            } else {
                WRITE
            }
        })
}
fn remove_created(path: &Path, file: &File) {
    // Do not remove a replacement that appeared after this run opened the file.
    if let (Ok(opened), Ok(current)) = (file.metadata(), fs::symlink_metadata(path))
        && opened.dev() == current.dev()
        && opened.ino() == current.ino()
    {
        let _ = fs::remove_file(path);
    }
}
fn write_pair(allow: &Path, config: &Path, text: &[u8]) -> Result<(), &'static str> {
    let mut allow_file = new_file(allow)?;
    let result = (|| {
        allow_file.write_all(ALLOW).map_err(|_| WRITE)?;
        let mut config_file = new_file(config)?;
        if config_file.write_all(text).is_err() {
            remove_created(config, &config_file);
            return Err(WRITE);
        }
        Ok(())
    })();
    if result.is_err() {
        remove_created(allow, &allow_file);
    }
    result
}
