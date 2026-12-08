//! CLI configuration (`cli.toml`), operator identity resolution, and CWD repository matching (ADR 0019).

use crate::{
    agent_preset::AgentPreset,
    repository::{Repository, canonical, discover_checkout_root, git_output},
    workflow::Profile,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Command,
};

pub const CLI_CONFIG_FILE: &str = "cli.toml";
const STATE_SQLITE_FILE: &str = "state.sqlite";

pub fn config_path(state_dir: &Path) -> PathBuf {
    state_dir.join(CLI_CONFIG_FILE)
}

pub fn resolve_config_path(state_dir: &Path) -> PathBuf {
    if let Some(explicit) = std::env::var_os("CLATTERFORGE_CONFIG").filter(|v| !v.is_empty()) {
        return PathBuf::from(explicit);
    }
    config_path(state_dir)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorPreference {
    #[default]
    Auto,
    Always,
    Never,
}

impl ColorPreference {
    fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "always" => Ok(Self::Always),
            "never" => Ok(Self::Never),
            other => bail!("invalid color preference '{other}' (expected auto, always, or never)"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemoteProfile {
    pub url: String,
    pub token_file: Option<PathBuf>,
    pub token_env: Option<String>,
}

impl RemoteProfile {
    /// Resolve the bearer token from `token_env` or `token_file`. Returns `Ok(None)` only
    /// when neither credential source was configured.
    pub fn resolve_token(&self) -> Result<Option<String>> {
        ensure!(
            !(self.token_file.is_some() && self.token_env.is_some()),
            "remote profile cannot set both token_file and token_env"
        );
        if let Some(env_name) = &self.token_env {
            let value = std::env::var(env_name)
                .with_context(|| format!("remote token env var '{env_name}' is not set"))?;
            let trimmed = value.trim().to_owned();
            ensure!(
                !trimmed.is_empty(),
                "remote token env var '{env_name}' is empty"
            );
            return Ok(Some(trimmed));
        }
        if let Some(path) = &self.token_file {
            let raw = fs::read_to_string(path)
                .with_context(|| format!("could not read remote token file {}", path.display()))?;
            let trimmed = raw.trim().to_owned();
            ensure!(
                !trimmed.is_empty(),
                "remote token file {} is empty",
                path.display()
            );
            return Ok(Some(trimmed));
        }
        Ok(None)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CliConfig {
    pub actor: Option<String>,
    pub color: ColorPreference,
    pub preview_bytes: Option<usize>,
    pub local_port: Option<u16>,
    pub default_remote: Option<String>,
    pub remotes: BTreeMap<String, RemoteProfile>,
}

impl CliConfig {
    /// Load `cli.toml` from `path`. Missing files return defaults; malformed or unknown fields
    /// fail closed.
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(contents) => Self::parse_toml(&contents)
                .with_context(|| format!("invalid CLI config {}", path.display())),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err).with_context(|| format!("read CLI config {}", path.display())),
        }
    }

    pub fn parse_toml(input: &str) -> Result<Self> {
        let mut config = Self::default();
        let mut section: Option<String> = None;
        let mut seen_top_keys: BTreeSet<String> = BTreeSet::new();
        let mut partial_remotes: BTreeMap<String, PartialRemote> = BTreeMap::new();

        let text = input.strip_prefix('\u{feff}').unwrap_or(input);
        for (idx, raw_line) in text.lines().enumerate() {
            let line_no = idx + 1;
            let stripped = strip_toml_comment(raw_line)
                .with_context(|| format!("line {line_no}: unterminated string"))?;
            let line = stripped.trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') {
                let header = line
                    .strip_prefix('[')
                    .and_then(|s| s.strip_suffix(']'))
                    .map(str::trim)
                    .with_context(|| format!("line {line_no}: malformed section header"))?;
                let remote_name = parse_remote_section(header)
                    .with_context(|| format!("line {line_no}: unsupported section [{header}]"))?;
                ensure!(
                    !partial_remotes.contains_key(&remote_name),
                    "line {line_no}: duplicate section [remotes.{remote_name}]"
                );
                partial_remotes.insert(remote_name.clone(), PartialRemote::default());
                section = Some(remote_name);
                continue;
            }

            let (raw_key, raw_value) = line
                .split_once('=')
                .with_context(|| format!("line {line_no}: expected key = value"))?;
            let key = raw_key.trim();
            let value = raw_value.trim();
            ensure!(is_bare_key(key), "line {line_no}: invalid key '{key}'");

            match section.as_deref() {
                None => {
                    ensure!(
                        seen_top_keys.insert(key.to_owned()),
                        "line {line_no}: duplicate key '{key}'"
                    );
                    match key {
                        "actor" => {
                            let s = parse_toml_string(value)
                                .with_context(|| format!("line {line_no}: actor"))?;
                            let trimmed = s.trim().to_owned();
                            ensure!(!trimmed.is_empty(), "line {line_no}: actor cannot be empty");
                            config.actor = Some(trimmed);
                        }
                        "color" => {
                            let s = parse_toml_string(value)
                                .with_context(|| format!("line {line_no}: color"))?;
                            config.color = ColorPreference::parse(&s)
                                .with_context(|| format!("line {line_no}"))?;
                        }
                        "preview_bytes" => {
                            let n = parse_positive_usize(value)
                                .with_context(|| format!("line {line_no}: preview_bytes"))?;
                            config.preview_bytes = Some(n);
                        }
                        "local_port" => {
                            let n = parse_positive_usize(value)
                                .with_context(|| format!("line {line_no}: local_port"))?;
                            let port = u16::try_from(n).with_context(|| {
                                format!("line {line_no}: local_port out of u16 range")
                            })?;
                            config.local_port = Some(port);
                        }
                        "default_remote" => {
                            let s = parse_toml_string(value)
                                .with_context(|| format!("line {line_no}: default_remote"))?;
                            let trimmed = s.trim().to_owned();
                            ensure!(
                                !trimmed.is_empty(),
                                "line {line_no}: default_remote cannot be empty"
                            );
                            config.default_remote = Some(trimmed);
                        }
                        other => bail!("line {line_no}: unknown config key '{other}'"),
                    }
                }
                Some(remote_name) => {
                    let entry = partial_remotes
                        .get_mut(remote_name)
                        .expect("section was inserted");
                    ensure!(
                        entry.seen_keys.insert(key.to_owned()),
                        "line {line_no}: duplicate key '{key}' in [remotes.{remote_name}]"
                    );
                    match key {
                        "url" => {
                            let s = parse_toml_string(value)
                                .with_context(|| format!("line {line_no}: url"))?;
                            let trimmed = s.trim().to_owned();
                            ensure!(
                                trimmed.starts_with("http://") || trimmed.starts_with("https://"),
                                "line {line_no}: remote url must start with http:// or https://"
                            );
                            entry.url = Some(trimmed);
                        }
                        "token_file" => {
                            let s = parse_toml_string(value)
                                .with_context(|| format!("line {line_no}: token_file"))?;
                            let trimmed = s.trim();
                            ensure!(
                                !trimmed.is_empty(),
                                "line {line_no}: token_file cannot be empty"
                            );
                            entry.token_file = Some(PathBuf::from(trimmed));
                        }
                        "token_env" => {
                            let s = parse_toml_string(value)
                                .with_context(|| format!("line {line_no}: token_env"))?;
                            let trimmed = s.trim().to_owned();
                            ensure!(
                                !trimmed.is_empty(),
                                "line {line_no}: token_env cannot be empty"
                            );
                            entry.token_env = Some(trimmed);
                        }
                        "token" => {
                            bail!(
                                "line {line_no}: inline 'token' is not permitted in cli.toml; use 'token_file' or 'token_env' instead"
                            );
                        }
                        other => bail!(
                            "line {line_no}: unknown key '{other}' in [remotes.{remote_name}]"
                        ),
                    }
                }
            }
        }

        for (name, partial) in partial_remotes {
            let url = partial
                .url
                .with_context(|| format!("[remotes.{name}] requires 'url'"))?;
            ensure!(
                !(partial.token_file.is_some() && partial.token_env.is_some()),
                "[remotes.{name}] cannot set both token_file and token_env"
            );
            config.remotes.insert(
                name,
                RemoteProfile {
                    url,
                    token_file: partial.token_file,
                    token_env: partial.token_env,
                },
            );
        }

        if let Some(default_remote) = &config.default_remote {
            ensure!(
                config.remotes.contains_key(default_remote),
                "default_remote '{default_remote}' is not defined under [remotes.{default_remote}]"
            );
        }

        Ok(config)
    }
}

#[derive(Default)]
struct PartialRemote {
    seen_keys: BTreeSet<String>,
    url: Option<String>,
    token_file: Option<PathBuf>,
    token_env: Option<String>,
}

fn is_bare_key(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn parse_remote_section(header: &str) -> Result<String> {
    let rest = header
        .strip_prefix("remotes.")
        .context("only [remotes.<name>] sections are supported")?
        .trim();
    let name = if (rest.starts_with('"') && rest.ends_with('"'))
        || (rest.starts_with('\'') && rest.ends_with('\''))
    {
        parse_toml_string(rest)?
    } else {
        ensure!(is_bare_key(rest), "invalid remote profile name '{rest}'");
        rest.to_owned()
    };
    let trimmed = name.trim().to_owned();
    ensure!(!trimmed.is_empty(), "remote profile name cannot be empty");
    Ok(trimmed)
}

fn strip_toml_comment(line: &str) -> Result<&str> {
    let bytes = line.as_bytes();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, &b) in bytes.iter().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'#' => return Ok(&line[..idx]),
                _ => {}
            }
        }
    }
    ensure!(
        !in_double && !in_single && !escaped,
        "unterminated string literal"
    );
    Ok(line)
}

fn parse_toml_string(raw: &str) -> Result<String> {
    if let Some(inner) = raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        ensure!(
            !inner.contains('\''),
            "single-quoted TOML literal strings cannot contain single quotes"
        );
        return Ok(inner.to_owned());
    }
    if let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch != '\\' {
                out.push(ch);
                continue;
            }
            match chars.next().context("dangling escape in string")? {
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => bail!("unsupported escape sequence '\\{other}'"),
            }
        }
        return Ok(out);
    }
    bail!("expected a quoted TOML string")
}

fn parse_positive_usize(raw: &str) -> Result<usize> {
    let cleaned: String = raw.chars().filter(|&c| c != '_').collect();
    let val: usize = cleaned
        .parse()
        .with_context(|| format!("expected positive integer, got '{raw}'"))?;
    ensure!(val > 0, "value must be greater than zero");
    Ok(val)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorSource {
    Flag,
    Env,
    Config,
    GitUserName,
    OsUsername,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ResolvedActor {
    pub name: String,
    pub source: ActorSource,
}

/// Pure operator identity resolution following ADR 0019 precedence:
/// `--by` > `CLATTERFORGE_ACTOR` > `cli.toml` `actor` > `git config user.name` > OS username.
/// Never falls back to a placeholder `'operator'` string.
pub fn resolve_actor_with(
    flag: Option<&str>,
    env_actor: Option<&str>,
    config_actor: Option<&str>,
    git_user_name: Option<&str>,
    os_user: Option<&str>,
) -> Result<ResolvedActor> {
    if let Some(raw) = flag {
        let trimmed = raw.trim();
        ensure!(!trimmed.is_empty(), "--by cannot be empty");
        return Ok(ResolvedActor {
            name: trimmed.to_owned(),
            source: ActorSource::Flag,
        });
    }
    for (candidate, source) in [
        (env_actor, ActorSource::Env),
        (config_actor, ActorSource::Config),
        (git_user_name, ActorSource::GitUserName),
        (os_user, ActorSource::OsUsername),
    ] {
        if let Some(trimmed) = candidate.map(str::trim).filter(|s| !s.is_empty()) {
            return Ok(ResolvedActor {
                name: trimmed.to_owned(),
                source,
            });
        }
    }
    bail!("could not determine operator identity; pass --by <name> or set `actor` in cli.toml")
}

/// Resolve the active operator identity from `--by`, environment, `cli.toml`, Git config, or OS user.
pub fn resolve_actor(flag: Option<&str>, config: &CliConfig, cwd: &Path) -> Result<ResolvedActor> {
    let env_actor = std::env::var("CLATTERFORGE_ACTOR").ok();
    let git_user = if flag.is_none()
        && env_actor
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none()
        && config.actor.is_none()
    {
        read_git_user_name(cwd)
    } else {
        None
    };
    let os_user = std::env::var("USERNAME")
        .ok()
        .or_else(|| std::env::var("USER").ok());
    resolve_actor_with(
        flag,
        env_actor.as_deref(),
        config.actor.as_deref(),
        git_user.as_deref(),
        os_user.as_deref(),
    )
}

fn read_git_user_name(cwd: &Path) -> Option<String> {
    if cwd.exists()
        && let Ok(out) = git_output(cwd, &["config", "--get", "user.name"])
        && out.exit_code == Some(0)
        && let Ok(text) = String::from_utf8(out.stdout.bytes)
    {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    if let Ok(out) = crate::process::bounded_output(
        Command::new("git")
            .args(["config", "--global", "--get", "user.name"])
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0"),
        5_000,
        64 * 1024,
    ) && out.exit_code == Some(0)
        && let Ok(text) = String::from_utf8(out.stdout.bytes)
    {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    None
}

#[derive(Debug, Clone)]
pub struct RepoContext {
    pub checkout: PathBuf,
    pub repository: Option<Repository>,
}

#[derive(Debug, Clone)]
pub enum ProfileMatch {
    Unique(Box<Profile>),
    Ambiguous(Vec<Profile>),
    None,
}

/// Inspect the current working directory for a Git checkout root and optional `Repository` identity.
pub fn detect_repo_context(cwd: &Path) -> Result<Option<RepoContext>> {
    let Some(checkout) = discover_checkout_root(cwd)? else {
        return Ok(None);
    };
    let repository = Repository::inspect(&checkout).ok();
    Ok(Some(RepoContext {
        checkout,
        repository,
    }))
}

fn canonical_or_raw(path: &Path) -> PathBuf {
    canonical(path).unwrap_or_else(|_| path.to_path_buf())
}

fn read_records_readonly<T: serde::de::DeserializeOwned>(
    db_path: &Path,
    table: &str,
) -> Result<Vec<T>> {
    use rusqlite::{Connection, OpenFlags};
    if !db_path.is_file() {
        return Ok(Vec::new());
    }
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)",
        [table],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(Vec::new());
    }
    let sql = format!("SELECT record FROM {table}");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let json: String = row.get(0)?;
        let parsed = serde_json::from_str::<T>(&json)
            .with_context(|| format!("decode {table} record in {}", db_path.display()))?;
        out.push(parsed);
    }
    Ok(out)
}

/// Match registered workflow profiles against the Git checkout in `cwd`.
/// Strictly read-only: never creates or alters tables in `state.sqlite`.
pub fn match_profiles_for_cwd(state_dir: &Path, cwd: &Path) -> Result<ProfileMatch> {
    let db_path = state_dir.join(STATE_SQLITE_FILE);
    if !db_path.is_file() {
        return Ok(ProfileMatch::None);
    }
    let Some(ctx) = detect_repo_context(cwd)? else {
        return Ok(ProfileMatch::None);
    };
    let profiles: Vec<Profile> = read_records_readonly(&db_path, "workflow_profiles")?;

    let mut matches: Vec<Profile> = profiles
        .iter()
        .filter(|p| canonical_or_raw(&p.repository.checkout) == ctx.checkout)
        .cloned()
        .collect();

    if matches.is_empty()
        && let Some(repo) = &ctx.repository
    {
        matches = profiles
            .into_iter()
            .filter(|p| p.repository.identity == repo.identity)
            .collect();
    }

    matches.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(match matches.len() {
        0 => ProfileMatch::None,
        1 => ProfileMatch::Unique(Box::new(matches.into_iter().next().expect("one match"))),
        _ => ProfileMatch::Ambiguous(matches),
    })
}

/// Match registered agent presets against the Git checkout in `cwd`.
/// Strictly read-only: never creates or alters tables in `state.sqlite`.
pub fn match_presets_for_cwd(state_dir: &Path, cwd: &Path) -> Result<Vec<AgentPreset>> {
    let db_path = state_dir.join(STATE_SQLITE_FILE);
    if !db_path.is_file() {
        return Ok(Vec::new());
    }
    let Some(ctx) = detect_repo_context(cwd)? else {
        return Ok(Vec::new());
    };
    let presets: Vec<AgentPreset> = read_records_readonly(&db_path, "agent_presets")?;
    let mut matches: Vec<AgentPreset> = presets
        .into_iter()
        .filter(|p| canonical_or_raw(&p.repository) == ctx.checkout)
        .collect();
    matches.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(matches)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agent_preset::AgentPresets,
        agents::{AgentBackend, LocalAgentPolicy},
        repository::git,
        workflow::{Workflows, builtin_router_config},
    };

    fn init_repo(dir: &Path, remote_url: Option<&str>) {
        fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-b", "main"]).unwrap();
        git(dir, &["config", "core.autocrlf", "false"]).unwrap();
        fs::write(dir.join("app.txt"), "hello\n").unwrap();
        fs::write(dir.join("README.md"), "# Demo\n").unwrap();
        git(dir, &["add", "."]).unwrap();
        git(
            dir,
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "core.hooksPath=",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                "init",
            ],
        )
        .unwrap();
        if let Some(url) = remote_url {
            git(dir, &["remote", "add", "origin", url]).unwrap();
        }
    }

    #[test]
    fn parse_cli_toml_handles_valid_config_and_windows_literal_paths() {
        let raw = r#"
# User CLI settings
actor = "Ada Lovelace"
color = "always" # inline comment
preview_bytes = 4096
local_port = 8788
default_remote = "lab"

[remotes.lab]
url = "https://forge.example.invalid:8443"
token_file = 'C:\fixtures\tokens\lab.token'

[remotes."staging"]
url = "http://127.0.0.1:8787"
token_env = "CF_STAGING_TOKEN"
"#;
        let cfg = CliConfig::parse_toml(raw).unwrap();
        assert_eq!(cfg.actor.as_deref(), Some("Ada Lovelace"));
        assert_eq!(cfg.color, ColorPreference::Always);
        assert_eq!(cfg.preview_bytes, Some(4096));
        assert_eq!(cfg.local_port, Some(8788));
        assert_eq!(cfg.default_remote.as_deref(), Some("lab"));
        assert_eq!(cfg.remotes.len(), 2);
        assert_eq!(
            cfg.remotes["lab"].token_file.as_deref(),
            Some(Path::new(r"C:\fixtures\tokens\lab.token"))
        );
        assert_eq!(
            cfg.remotes["staging"].token_env.as_deref(),
            Some("CF_STAGING_TOKEN")
        );
    }

    #[test]
    fn parse_cli_toml_rejects_inline_token_unknown_keys_and_bad_defaults() {
        let inline_token =
            "[remotes.bad]\nurl = \"https://forge.example.invalid\"\ntoken = \"secret\"\n";
        let err = CliConfig::parse_toml(inline_token).unwrap_err().to_string();
        assert!(err.contains("token_file"), "{err}");

        let unknown_key = "unknown_setting = \"x\"\n";
        assert!(CliConfig::parse_toml(unknown_key).is_err());

        let unknown_section = "[other]\na = \"b\"\n";
        assert!(CliConfig::parse_toml(unknown_section).is_err());

        let dup_key = "actor = \"a\"\nactor = \"b\"\n";
        assert!(CliConfig::parse_toml(dup_key).is_err());

        let bad_default = "default_remote = \"missing\"\n";
        assert!(CliConfig::parse_toml(bad_default).is_err());

        let bad_url = "[remotes.a]\nurl = \"ftp://example.invalid\"\n";
        assert!(CliConfig::parse_toml(bad_url).is_err());
    }

    #[test]
    fn load_missing_cli_toml_returns_default_and_remote_reads_token_file() {
        let dir = tempfile::tempdir().unwrap();
        let missing = CliConfig::load(&dir.path().join("cli.toml")).unwrap();
        assert_eq!(missing, CliConfig::default());

        let tok = dir.path().join("tok.txt");
        fs::write(&tok, "  tok-123\n").unwrap();
        let remote = RemoteProfile {
            url: "http://127.0.0.1:8787".into(),
            token_file: Some(tok),
            token_env: None,
        };
        assert_eq!(remote.resolve_token().unwrap().as_deref(), Some("tok-123"));
    }

    #[test]
    fn resolve_actor_with_enforces_precedence_and_refuses_blank_or_missing() {
        let flag = resolve_actor_with(
            Some(" Flag User "),
            Some("env-user"),
            Some("cfg-user"),
            Some("git-user"),
            Some("os-user"),
        )
        .unwrap();
        assert_eq!(flag.source, ActorSource::Flag);
        assert_eq!(flag.name, "Flag User");

        let env = resolve_actor_with(
            None,
            Some("env-user"),
            Some("cfg-user"),
            Some("git-user"),
            Some("os-user"),
        )
        .unwrap();
        assert_eq!(env.source, ActorSource::Env);

        let cfg =
            resolve_actor_with(None, Some(" "), Some("cfg-user"), Some("git"), Some("os")).unwrap();
        assert_eq!(cfg.source, ActorSource::Config);

        let git = resolve_actor_with(None, None, None, Some("git-user"), Some("os")).unwrap();
        assert_eq!(git.source, ActorSource::GitUserName);

        let os = resolve_actor_with(None, None, None, None, Some("os-user")).unwrap();
        assert_eq!(os.source, ActorSource::OsUsername);

        let blank_flag = resolve_actor_with(Some("   "), None, Some("cfg"), None, None);
        assert!(blank_flag.is_err());

        let none = resolve_actor_with(None, Some(""), None, Some(" "), None);
        assert!(none.is_err());
    }

    #[test]
    fn read_git_user_name_reads_local_repo_config() {
        let dir = tempfile::tempdir().unwrap();
        let repo_dir = dir.path().join("repo");
        init_repo(&repo_dir, None);
        git(&repo_dir, &["config", "user.name", "Local Fixture Author"]).unwrap();
        assert_eq!(
            read_git_user_name(&repo_dir).as_deref(),
            Some("Local Fixture Author")
        );
    }

    #[test]
    fn detect_repo_context_and_match_profiles_and_presets() {
        let dir = tempfile::tempdir().unwrap();
        let state_dir = dir.path().join("state");
        fs::create_dir_all(&state_dir).unwrap();

        let bare = dir.path().join("upstream.git");
        git(dir.path(), &["init", "--bare", bare.to_str().unwrap()]).unwrap();
        let remote_url = format!("file://{}", bare.to_string_lossy().replace('\\', "/"));

        let repo1 = dir.path().join("repo1");
        init_repo(&repo1, Some(&remote_url));
        let sub1 = repo1.join("nested").join("pkg");
        fs::create_dir_all(&sub1).unwrap();

        let non_git = dir.path().join("plain");
        fs::create_dir_all(&non_git).unwrap();
        assert!(detect_repo_context(&non_git).unwrap().is_none());

        // Must not create state.sqlite or tables on read-only match when state is uninitialized
        // or when an existing DB lacks workflow/preset tables.
        assert!(matches!(
            match_profiles_for_cwd(&state_dir, &sub1).unwrap(),
            ProfileMatch::None
        ));
        assert!(!state_dir.join(STATE_SQLITE_FILE).exists());

        let minimal_db = state_dir.join(STATE_SQLITE_FILE);
        {
            let conn = rusqlite::Connection::open(&minimal_db).unwrap();
            conn.execute_batch("CREATE TABLE unrelated(id INTEGER PRIMARY KEY);")
                .unwrap();
        }
        assert!(matches!(
            match_profiles_for_cwd(&state_dir, &sub1).unwrap(),
            ProfileMatch::None
        ));
        assert!(match_presets_for_cwd(&state_dir, &sub1).unwrap().is_empty());
        {
            let conn = rusqlite::Connection::open_with_flags(
                &minimal_db,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap();
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE name IN ('workflow_profiles', 'agent_presets')",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(count, 0, "read-only match must not create missing tables");
        }
        {
            let conn = rusqlite::Connection::open(&minimal_db).unwrap();
            conn.execute_batch(
                "CREATE TABLE workflow_profiles(name TEXT PRIMARY KEY, record TEXT NOT NULL);
                 INSERT INTO workflow_profiles(name, record) VALUES ('broken', '{not-json');",
            )
            .unwrap();
        }
        assert!(
            match_profiles_for_cwd(&state_dir, &sub1).is_err(),
            "corrupt workflow_profiles record must propagate error"
        );
        fs::remove_file(&minimal_db).unwrap();

        let exe = std::env::current_exe().unwrap();
        let backend = AgentBackend::Local(
            LocalAgentPolicy::inspect(
                &exe,
                "http://127.0.0.1:11434".into(),
                "gemma4:26b".into(),
                None,
            )
            .unwrap(),
        );
        AgentPresets::open(&state_dir)
            .unwrap()
            .create(
                "worker-a",
                crate::repository::canonical(&repo1).unwrap(),
                backend.clone(),
                vec!["app.txt".into()],
                vec!["README.md".into()],
                exe.clone(),
                vec![],
                5000,
                5000,
                None,
                "fixture-tester",
            )
            .unwrap();
        Workflows::open(&state_dir)
            .unwrap()
            .create_profile(
                "proj-a".into(),
                builtin_router_config(&state_dir),
                vec![("worker-a".into(), "edit app".into())],
                4,
                60_000,
                "fixture-tester".into(),
            )
            .unwrap();

        match match_profiles_for_cwd(&state_dir, &sub1).unwrap() {
            ProfileMatch::Unique(p) => assert_eq!(p.name, "proj-a"),
            other => panic!("expected unique profile match, got {other:?}"),
        }
        let presets = match_presets_for_cwd(&state_dir, &sub1).unwrap();
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0].name, "worker-a");

        // Second checkout sharing the same remote identity matches by identity fallback.
        let repo2 = dir.path().join("repo2");
        init_repo(&repo2, Some(&remote_url));
        match match_profiles_for_cwd(&state_dir, &repo2).unwrap() {
            ProfileMatch::Unique(p) => assert_eq!(p.name, "proj-a"),
            other => panic!("expected identity fallback match, got {other:?}"),
        }

        // Second profile on the same checkout becomes ambiguous.
        Workflows::open(&state_dir)
            .unwrap()
            .create_profile(
                "proj-b".into(),
                builtin_router_config(&state_dir),
                vec![("worker-a".into(), "review app".into())],
                4,
                60_000,
                "fixture-tester".into(),
            )
            .unwrap();
        match match_profiles_for_cwd(&state_dir, &repo1).unwrap() {
            ProfileMatch::Ambiguous(list) => {
                assert_eq!(list.len(), 2);
                assert_eq!(list[0].name, "proj-a");
                assert_eq!(list[1].name, "proj-b");
            }
            other => panic!("expected ambiguous match, got {other:?}"),
        }
    }
}
