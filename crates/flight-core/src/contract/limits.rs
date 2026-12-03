/// The contract major version.
pub const CONTRACT_VERSION: u32 = 1;
/// The Radio post body cap.
pub const POST_BODY_MAX_BYTES: usize = 4096;
/// The Radio socket request line cap.
pub const RADIO_REQUEST_LINE_MAX_BYTES: usize = 16384;
/// The member and host name cap in characters.
pub const NAME_MAX_CHARS: usize = 64;
/// The request note cap.
pub const NOTE_MAX_BYTES: usize = 3072;
/// The serialized task cap.
pub const TASK_MAX_BYTES: usize = 65536;
/// The command result cap.
pub const RESULT_MAX_BYTES: usize = 1048576;
/// The command summary cap.
pub const SUMMARY_MAX_BYTES: usize = 16384;
/// The review body cap.
pub const REVIEW_BODY_MAX_BYTES: usize = 65536;
/// The line comment body cap.
pub const COMMENT_BODY_MAX_BYTES: usize = 8192;
/// The line comments per review cap.
pub const COMMENTS_MAX: usize = 100;
/// The relative path cap.
pub const PATH_MAX_BYTES: usize = 1024;
/// The reply link cap.
pub const LINK_MAX_BYTES: usize = 512;
/// The fetched title cap.
pub const FETCHED_TITLE_MAX_BYTES: usize = 1024;
/// The fetched body cap.
pub const FETCHED_BODY_MAX_BYTES: usize = 262144;
/// The fetched diff cap.
pub const FETCHED_DIFF_MAX_BYTES: usize = 2097152;
/// The fetched checks cap.
pub const FETCHED_CHECKS_MAX_BYTES: usize = 262144;
/// The fetched log cap.
pub const FETCHED_LOG_MAX_BYTES: usize = 1048576;
/// The fetched item count cap.
pub const FETCHED_MAX_ITEMS: usize = 32;
/// The command argument count cap.
pub const COMMAND_MAX_ARGS: usize = 64;
/// The command argument byte cap.
pub const COMMAND_ARG_MAX_BYTES: usize = 4096;
/// The environment name count cap.
pub const ENV_MAX_NAMES: usize = 32;
/// The configured flight count cap.
pub const FLIGHTS_MAX: usize = 64;
/// The configured room count cap.
pub const ROOMS_MAX: usize = 64;
/// The requester rule count cap.
pub const FROM_MAX: usize = 64;
/// The repository count cap.
pub const REPOS_MAX: usize = 256;
/// The successful command exit code.
pub const EXIT_DONE: i32 = 0;
/// The refused command exit code.
pub const EXIT_REFUSED: i32 = 2;
/// The failed command exit code.
pub const EXIT_FAILED: i32 = 3;
