//! `flotilla setup` and `flotilla doctor`, run on the machine that serves Flotilla. Paired
//! clients never enter secrets: the boat key, GitHub's sign-in and the Claude token agents sign
//! in with are set up here, and every client's Settings shows what `doctor` finds, with what to
//! run here.
//!
//! `setup` walks through the boat key (pasted, or `--boat-key-file`, or `BOAT_API_KEY`; checked,
//! then kept), `gh auth login`, the Claude token for agents (`claude setup-token` run here and
//! its token pasted, or `--claude-token-file`, or `CLAUDE_CODE_OAUTH_TOKEN`; checked, then kept),
//! titles and previews (with that token), Tailscale Serve (`--tailscale-serve`), notifications to phones
//! (`--apns-key`, or the push relay: `--push-relay`, `--no-push-relay`), offers remote MCP (off
//! unless it's asked for: `--mcp`, `--mcp-funnel`), then prints a pairing link. Without a terminal, or with `--non-interactive`, it asks nothing: what it isn't given
//! it checks as it is, and says what to run.

use flotilla_core::doctor::{self, Diagnosis, Health, System};
use flotilla_core::secrets::{self, Name, Source};
use flotilla_core::store::Store;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct Options<'a> {
    pub paths: &'a crate::Paths,
    pub boat_key_file: Option<PathBuf>,
    pub claude_token_file: Option<PathBuf>,
    /// `--tailscale-serve` (true) or `--no-tailscale-serve` (false).
    pub tailscale: Option<bool>,
    pub skip_github: bool,
    pub skip_claude: bool,
    pub non_interactive: bool,
    pub port: u16,
    pub ttl: std::time::Duration,
    /// `--apns-key`, `--apns-key-id`, `--apns-team-id`.
    pub apns: Option<Apns>,
    /// `--push-relay <URL>` (Some(Some)) or `--no-push-relay` (Some(None)).
    pub push_relay: Option<Option<String>>,
    pub mcp: McpFlags,
}

/// What `setup` was told about remote MCP.
#[derive(Debug, Default, Clone)]
pub struct McpFlags {
    /// `--mcp`.
    pub on: bool,
    /// `--no-mcp`.
    pub off: bool,
    pub port: Option<u16>,
    pub host: Option<String>,
    /// `--mcp-funnel`.
    pub funnel: bool,
    pub url: Option<String>,
}

impl McpFlags {
    /// Whether anything said to turn it on.
    fn said_on(&self) -> bool {
        self.on || self.port.is_some() || self.host.is_some() || self.funnel || self.url.is_some()
    }
}

/// An APNs key to keep, for notifications to phones.
pub struct Apns {
    pub key: PathBuf,
    pub key_id: Option<String>,
    pub team_id: String,
}

/// `flotilla setup`.
pub fn setup(o: Options) -> Result<(), String> {
    let ask = Asker {
        on: !o.non_interactive && std::io::stdin().is_terminal(),
    };
    let path = &o.paths.db;
    println!("Setting up Flotilla in {}", o.paths.dir.display());
    let store = Store::open(path).map_err(|e| format!("Couldn't open {}: {e}", path.display()))?;
    let db = doctor::database(path);
    if db.health == Health::Fail {
        return Err(db.says);
    }

    println!();
    println!("1. boat API key");
    boat_key(&o, &ask)?;

    println!();
    println!("2. GitHub");
    if o.skip_github {
        println!("   Skipped.");
    } else {
        github(&ask);
    }

    println!();
    println!("3. Agents (Claude Code)");
    if o.skip_claude {
        println!("   Skipped.");
    } else {
        let given = claude_token_given(&o)?;
        agents(given, &secrets::store(), &System, &ask);
    }

    println!();
    println!("4. Titles and previews");
    let model = flotilla_core::summarize::configured_model(&store).unwrap_or_default();
    if o.skip_claude {
        println!("   Skipped.");
    } else {
        titles(&System, &ask, &model);
    }

    println!();
    println!("5. Tailscale");
    let name = tailscale(&o, &ask, &store);

    println!();
    println!("6. Notifications to phones");
    push(&o, &store)?;

    println!();
    println!("7. Remote MCP (optional)");
    remote_mcp(&o, &ask, &store)?;

    // Pairing links give this out until `flotilla serve` says where it is.
    let url = match &name {
        Some(name) => format!("https://{name}"),
        None => store
            .kv_get(flotilla_engine::host::SERVER_URL_KEY)
            .ok()
            .flatten()
            .filter(|u| !u.starts_with("https://"))
            .unwrap_or_else(|| format!("http://127.0.0.1:{}", o.port)),
    };
    store
        .kv_set(flotilla_engine::host::SERVER_URL_KEY, &url)
        .map_err(|e| e.to_string())?;

    println!();
    println!("Checking…");
    let d = doctor::run(
        &System,
        &doctor::At {
            db: path.clone(),
            tailscale: true,
            serving: None,
            mcp: None,
            app: false,
            gate: Default::default(),
        },
    );
    for line in doctor::lines(&d) {
        println!("  {line}");
    }

    println!();
    let running = flotilla_core::lock::holder(path);
    let serve = start_command(o.paths, cfg!(target_os = "linux"));
    match running {
        Some(h) if h.kind == "app" => println!(
            "The app is open on this database (pid {}): quit it, then start the server: {serve}",
            h.pid
        ),
        Some(h) => println!(
            "A server is running here (pid {}): restart it to use what changed (`flotilla service restart`, if it's the service).",
            h.pid
        ),
        None => println!("Start the server: {serve}"),
    }
    let code = store
        .mint_code(o.ttl, "setup", flotilla_core::util::now_ms())
        .map_err(|e| e.to_string())?;
    println!();
    crate::print_pairing(path, &url, &code);
    if d.checks
        .iter()
        .any(|c| c.check == doctor::CheckOf::BoatKey && c.health == Health::Fail)
    {
        return Err("The boat key doesn't work yet".into());
    }
    Ok(())
}

/// How to start the server on this data. On Linux it runs best as a service, which starts at
/// boot; a service keeps its database as flotilla.db in a data directory, so a database named
/// with `--db` can only be served.
fn start_command(paths: &crate::Paths, linux: bool) -> String {
    if linux && paths.given != crate::Given::Db {
        format!(
            "{} (or {})",
            paths.command("service install"),
            paths.command("serve")
        )
    } else {
        paths.command("serve")
    }
}

/// The boat key: given now (a file, or `BOAT_API_KEY`), else the one kept, else pasted. It's
/// checked before it's kept.
fn boat_key(o: &Options, ask: &Asker) -> Result<(), String> {
    let s = secrets::store();
    let given = match &o.boat_key_file {
        Some(f) => Some((
            secrets::read_file(f, Name::BoatKey).map_err(|e| e.to_string())?,
            Source::File(f.clone()),
        )),
        None => std::env::var(Name::BoatKey.env())
            .ok()
            .map(|k| k.trim().to_string())
            .filter(|k| !k.is_empty())
            .map(|k| (k, Source::Env(Name::BoatKey.env()))),
    };
    let kept = s.kept(Name::BoatKey).map_err(|e| e.to_string())?;
    let mut candidate = match (given, kept) {
        (Some(g), _) => Some(g),
        (None, Some((k, source))) => {
            let ends: String = k
                .chars()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            if !ask.on
                || ask.yes(
                    &format!("   A key ending …{ends} is kept in {source}. Keep it?"),
                    true,
                )
            {
                Some((k, source))
            } else {
                None
            }
        }
        (None, None) => None,
    };
    for _ in 0..3 {
        let (key, source) = match candidate.take() {
            Some(c) => c,
            None if ask.on => {
                println!("   Make a key with everything Flotilla uses:");
                println!("     {}", doctor::boat_key_command());
                let key = ask.secret("   Paste it here (it isn't shown): ")?;
                if key.is_empty() {
                    continue;
                }
                (key, Source::Pasted)
            }
            None => {
                return Err(format!(
                    "No boat API key: pass {} (a file only you can read), or set {}",
                    Name::BoatKey.flag(),
                    Name::BoatKey.env()
                ));
            }
        };
        let d = doctor::boat_key(&System, &key, &source);
        say(&d);
        if d.health == Health::Fail {
            if ask.on && !matches!(source, Source::File(_)) {
                continue;
            }
            return Err("The boat key doesn't work".into());
        }
        if matches!(source, Source::Keychain(_) | Source::Dir(_)) {
            return Ok(());
        }
        let at = s
            .set(Name::BoatKey, &key)
            .map_err(|e| format!("Couldn't keep the key: {e}"))?;
        println!("   Kept in {at}.");
        return Ok(());
    }
    Err("The boat key doesn't work".into())
}

/// The APNs key, if one's given: checked, then kept with the secrets, its ids in the database.
/// The relay to send through without one, or none, if that's given. Otherwise what's there.
fn push(o: &Options, store: &Store) -> Result<(), String> {
    if let Some(relay) = &o.push_relay {
        let kept = match relay {
            Some(url) => flotilla_core::push::relay_url(url)?,
            None => "off".to_string(),
        };
        store
            .kv_set(flotilla_core::push::RELAY_KEY, &kept)
            .map_err(|e| e.to_string())?;
    }
    if let Some(a) = &o.apns {
        let text = std::fs::read_to_string(&a.key)
            .map_err(|e| format!("Couldn't read {}: {e}", a.key.display()))?;
        let key_id = a
            .key_id
            .clone()
            .or_else(|| flotilla_core::push::key_id_of_file(&a.key))
            .ok_or("Say the key's id: --apns-key-id")?;
        let kept = flotilla_core::push::keepable(&text)?;
        // Checked whole before anything is kept.
        flotilla_core::push::Config::new(&kept, &key_id, &a.team_id)?;
        let at = secrets::store()
            .set(Name::ApnsKey, &kept)
            .map_err(|e| format!("Couldn't keep the APNs key: {e}"))?;
        store
            .kv_set(flotilla_core::push::KEY_ID_KEY, key_id.trim())
            .map_err(|e| e.to_string())?;
        store
            .kv_set(flotilla_core::push::TEAM_ID_KEY, a.team_id.trim())
            .map_err(|e| e.to_string())?;
        println!("   Kept in {at}. You can delete {} now.", a.key.display());
    }
    say(&doctor::push(flotilla_core::push::status(Some(store))));
    Ok(())
}

/// gh signed in with the scope Flotilla needs: `gh auth login` (or refresh) run here if not.
fn github(ask: &Asker) {
    let mut d = doctor::github(&System);
    say(&d);
    // gh's own sign-in can be fixed from here; the rest is up to you.
    let fixable = |d: &Diagnosis| {
        d.health == Health::Fail && d.fix.first().is_some_and(|f| f.starts_with("gh auth "))
    };
    if ask.on && fixable(&d) && ask.yes("   Run it now?", true) {
        let fix = d.fix[0].clone();
        if run_here(&fix) {
            d = doctor::github(&System);
            say(&d);
        }
    }
}

/// The Claude token given now: `--claude-token-file`, else `CLAUDE_CODE_OAUTH_TOKEN`.
fn claude_token_given(o: &Options) -> Result<Option<(String, Source)>, String> {
    Ok(match &o.claude_token_file {
        Some(f) => Some((
            secrets::read_file(f, Name::ClaudeToken).map_err(|e| e.to_string())?,
            Source::File(f.clone()),
        )),
        None => std::env::var(Name::ClaudeToken.env())
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .map(|t| (t, Source::Env(Name::ClaudeToken.env()))),
    })
}

/// Agents: the Claude token they sign in with (they can't without one). A token given now is
/// checked, then kept; else the one kept, if it works and you keep it; else `claude
/// setup-token` runs here and the token it prints is pasted, checked and kept. Whether agents
/// can run with what's kept now.
fn agents(
    given: Option<(String, Source)>,
    store: &secrets::SecretStore,
    probe: &dyn doctor::Probe,
    term: &dyn Terminal,
) -> bool {
    if !probe.claude_found() {
        term.say(&said(&doctor::agents(probe, false)));
        return false;
    }
    let kept = match store.kept(Name::ClaudeToken) {
        Ok(k) => k,
        Err(e) => {
            term.say(&format!("   ✗ {e}"));
            None
        }
    };
    // One kept that you'd rather replace stays until another is kept.
    let mut old = None;
    let mut candidate = match (given, kept) {
        (Some(g), _) => Some(g),
        (None, Some((t, source))) => {
            if !term.asks()
                || term.yes(
                    &format!("   A Claude token is kept in {source}. Keep it?"),
                    true,
                )
            {
                Some((t, source))
            } else {
                old = Some(source);
                None
            }
        }
        (None, None) => None,
    };
    // `claude setup-token` ran: a token that didn't work is pasted again, not made again.
    let mut made = false;
    for _ in 0..3 {
        let (token, source) = match candidate.take() {
            Some(c) => c,
            None if term.asks() => {
                if !made {
                    term.say(
                        "   Agents on this server sign in to Claude with a token from `claude setup-token`.",
                    );
                    if !term.yes("   Make one with `claude setup-token` now?", true) {
                        break;
                    }
                    if !term.run(doctor::CLAUDE_SETUP_TOKEN) {
                        break;
                    }
                    made = true;
                }
                let token = match term.secret("   Paste the token it printed (it isn't shown): ") {
                    Ok(t) => t,
                    Err(_) => break,
                };
                if token.is_empty() {
                    continue;
                }
                (token, Source::Pasted)
            }
            None => break,
        };
        let d = doctor::claude_token(probe, &token, &source);
        term.say(&said(&d));
        if d.health == Health::Fail {
            if term.asks() && !matches!(source, Source::File(_)) {
                continue;
            }
            return false;
        }
        if matches!(source, Source::Keychain(_) | Source::Dir(_)) {
            return true;
        }
        return match store.set(Name::ClaudeToken, &token) {
            Ok(at) => {
                term.say(&format!("   Kept in {at}."));
                true
            }
            Err(e) => {
                term.say(&format!("   ✗ Couldn't keep the token: {e}"));
                false
            }
        };
    }
    if let Some(source) = old {
        term.say(&format!("   The token kept in {source} stays."));
        return false;
    }
    term.say(&format!(
        "   ✗ No Claude token: agents can't run. Run `{}`, then run `flotilla setup` again \
         and paste the token, or pass it in a file only you can read with {}, or set {}.",
        doctor::CLAUDE_SETUP_TOKEN,
        Name::ClaudeToken.flag(),
        Name::ClaudeToken.env()
    ));
    false
}

/// Titles and previews: with the Claude token agents use, once there is one (or the CLI's own
/// sign-in). Nothing to set up of their own.
fn titles(probe: &dyn doctor::Probe, term: &dyn Terminal, model: &str) {
    if model.is_empty() {
        term.say("   Off in Settings.");
        return;
    }
    term.say(&said(&doctor::claude(probe, model)));
}

/// Whether to forward the tailnet's HTTPS to the server: this machine's tailnet name when it
/// does.
fn tailscale(o: &Options, ask: &Asker, store: &Store) -> Option<String> {
    let status = flotilla_core::tailscale::status();
    let on = match o.tailscale {
        Some(on) => on,
        None if store
            .kv_get(flotilla_core::tailscale::KEY)
            .ok()
            .flatten()
            .as_deref()
            == Some("on") =>
        {
            true
        }
        None => match &status {
            Ok(s) if ask.on && s.running && s.name.is_some() => ask.yes(
                &format!(
                    "   Reach the server from your tailnet at https://{}?",
                    s.name.as_deref().unwrap_or_default()
                ),
                false,
            ),
            Ok(_) => false,
            Err(_) => {
                println!("   Not installed: skipped.");
                return None;
            }
        },
    };
    let _ = store.kv_set(flotilla_core::tailscale::KEY, if on { "on" } else { "off" });
    if !on {
        println!("   Off: the server answers on this machine only.");
        return None;
    }
    // The checks' own verdict, as `flotilla doctor` gives it, and the name from what it read:
    // read now, after any question.
    let (d, name) = doctor::tailscale_ready(flotilla_core::tailscale::status());
    say(&d);
    name
}

/// Remote MCP as it's to be, from the flags and what's kept: off unless something turns it on
/// (a flag now, or kept from before). The flags change only what they say.
fn mcp_wanted(
    f: &McpFlags,
    kept: Option<flotilla_core::remote_mcp::Settings>,
) -> Result<Option<flotilla_core::remote_mcp::Settings>, String> {
    use flotilla_core::remote_mcp::{DEFAULT_PORT, Settings, check_url};
    if f.off {
        return Ok(None);
    }
    if !f.said_on() {
        return Ok(kept);
    }
    let mut s = kept.unwrap_or_else(|| Settings::on(DEFAULT_PORT));
    if let Some(p) = f.port {
        s.port = p;
    }
    if let Some(h) = &f.host {
        h.trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .map_err(|_| format!("--mcp-host {h} isn't an IP address"))?;
        s.host = Some(h.clone()).filter(|h| h != "127.0.0.1");
    }
    if f.funnel {
        (s.funnel, s.url) = (true, None);
    }
    if let Some(u) = &f.url {
        (s.funnel, s.url) = (false, Some(check_url(u)?));
    }
    Ok(Some(s))
}

/// Remote MCP: off unless asked for. On a terminal with nothing said, it's offered (No unless
/// you say yes), and then how to publish it: Tailscale Funnel when this machine can, else the
/// address something else publishes it at, or none (this machine only).
fn remote_mcp(o: &Options, ask: &Asker, store: &Store) -> Result<(), String> {
    use flotilla_core::remote_mcp::{self, DEFAULT_PORT, Settings};
    let kept = remote_mcp::load(store);
    let mut wanted = mcp_wanted(&o.mcp, kept.clone())?;
    if wanted.is_none()
        && !o.mcp.off
        && ask.on
        && ask.yes(
            "   Let assistants in other clouds (Grok, Muse) reach this server's MCP over HTTPS?",
            false,
        )
    {
        let mut s = Settings::on(DEFAULT_PORT);
        match flotilla_core::tailscale::status() {
            Ok(t) if t.running && t.name.is_some() && t.funnel.is_some() => s.funnel = ask.yes(
                "   Publish it with Tailscale Funnel (only it: the rest stays on your tailnet)?",
                true,
            ),
            _ => {}
        }
        if !s.funnel {
            let url = ask.line("   Its public address, if a tunnel or proxy publishes it (https://…), or Enter for this machine only: ")?;
            if !url.is_empty() {
                s.url = Some(remote_mcp::check_url(&url)?);
            }
        }
        wanted = Some(s);
    }
    remote_mcp::save(store, wanted.as_ref()).map_err(|e| e.to_string())?;
    match &wanted {
        None => println!("   Off."),
        Some(s) => {
            let at = doctor::At {
                db: o.paths.db.clone(),
                tailscale: true,
                serving: None,
                mcp: None,
                app: false,
                gate: Default::default(),
            };
            say(&doctor::remote_mcp(&System, Some(s), &at));
            if kept.as_ref() != Some(s) {
                println!(
                    "       Assistants only: `{}` makes one, or an assistant signs in with a pairing code.",
                    o.paths.command("pair --assistant --token")
                );
            }
        }
    }
    Ok(())
}

/// `flotilla doctor`: a running server's checks (it knows where it serves; the app on This
/// Mac runs one too, with its own fixes), else this machine's as they are.
pub fn doctor(db: &Path) -> Result<bool, String> {
    let server = flotilla_core::lock::holder(db).and_then(|h| h.address);
    let d = match server {
        Some(address) => crate::remote::doctor(&address)?,
        None => doctor::run(
            &System,
            &doctor::At {
                db: db.to_path_buf(),
                tailscale: true,
                serving: None,
                mcp: None,
                app: false,
                gate: Default::default(),
            },
        ),
    };
    for line in doctor::lines(&d) {
        println!("{line}");
    }
    Ok(d.ok())
}

fn say(d: &Diagnosis) {
    println!("{}", said(d));
}

/// A check as setup says it: a line, and the commands that fix it under it.
fn said(d: &Diagnosis) -> String {
    let mark = match d.health {
        Health::Ok => "✓",
        Health::Warn => "!",
        Health::Fail => "✗",
        Health::Off => "-",
    };
    let mut out = format!("   {mark} {}", d.says);
    for f in &d.fix {
        out += &format!("\n       {f}");
    }
    out
}

/// Run a command line here, on this terminal; whether it worked.
fn run_here(line: &str) -> bool {
    let parts: Vec<&str> = line.split_whitespace().collect();
    let Some((program, args)) = parts.split_first() else {
        return false;
    };
    println!("   $ {line}");
    match Command::new(program).args(args).status() {
        Ok(s) => s.success(),
        Err(e) => {
            println!("   ✗ Couldn't run {program}: {e}");
            false
        }
    }
}

/// What setup asks and runs on the terminal: [`Asker`] on the real one, a stand-in in tests.
trait Terminal {
    /// Whether there's someone to ask.
    fn asks(&self) -> bool;
    fn yes(&self, question: &str, default: bool) -> bool;
    /// A line typed without it showing.
    fn secret(&self, prompt: &str) -> Result<String, String>;
    /// Run a command line here, on this terminal; whether it worked.
    fn run(&self, line: &str) -> bool;
    fn say(&self, text: &str);
}

impl Terminal for Asker {
    fn asks(&self) -> bool {
        self.on
    }
    fn yes(&self, question: &str, default: bool) -> bool {
        Asker::yes(self, question, default)
    }
    fn secret(&self, prompt: &str) -> Result<String, String> {
        Asker::secret(self, prompt)
    }
    fn run(&self, line: &str) -> bool {
        run_here(line)
    }
    fn say(&self, text: &str) {
        println!("{text}");
    }
}

/// Questions on the terminal, when there is one.
struct Asker {
    on: bool,
}

impl Asker {
    fn yes(&self, question: &str, default: bool) -> bool {
        print!("{question} {} ", if default { "[Y/n]" } else { "[y/N]" });
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        if std::io::stdin().lock().read_line(&mut line).is_err() {
            return default;
        }
        match line.trim().to_lowercase().as_str() {
            "" => default,
            a => a.starts_with('y'),
        }
    }

    /// A line typed, as it's typed.
    fn line(&self, prompt: &str) -> Result<String, String> {
        print!("{prompt}");
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        std::io::stdin()
            .lock()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
        Ok(line.trim().to_string())
    }

    /// A line typed without it showing.
    fn secret(&self, prompt: &str) -> Result<String, String> {
        print!("{prompt}");
        let _ = std::io::stdout().flush();
        let quiet = Command::new("stty")
            .arg("-echo")
            .stdin(std::process::Stdio::inherit())
            .status()
            .is_ok_and(|s| s.success());
        let mut line = String::new();
        let read = std::io::stdin().lock().read_line(&mut line);
        if quiet {
            let _ = Command::new("stty")
                .arg("echo")
                .stdin(std::process::Stdio::inherit())
                .status();
            println!();
        }
        read.map_err(|e| e.to_string())?;
        Ok(line.trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Remote MCP stays as it is (off, for a server that never turned it on) unless a flag
    /// says otherwise; each flag changes only what it says.
    #[test]
    fn remote_mcp_is_off_unless_asked_for() {
        use flotilla_core::remote_mcp::Settings;
        let none = McpFlags::default();
        assert_eq!(mcp_wanted(&none, None).unwrap(), None);
        let kept = Settings {
            funnel: true,
            ..Settings::on(9000)
        };
        assert_eq!(
            mcp_wanted(&none, Some(kept.clone())).unwrap(),
            Some(kept.clone())
        );
        assert_eq!(
            mcp_wanted(
                &McpFlags {
                    off: true,
                    ..McpFlags::default()
                },
                Some(kept.clone())
            )
            .unwrap(),
            None
        );
        assert_eq!(
            mcp_wanted(
                &McpFlags {
                    on: true,
                    ..McpFlags::default()
                },
                None
            )
            .unwrap(),
            Some(Settings::on(8787))
        );
        let funnel = mcp_wanted(
            &McpFlags {
                funnel: true,
                ..McpFlags::default()
            },
            None,
        )
        .unwrap()
        .unwrap();
        assert!(funnel.funnel && funnel.url.is_none() && funnel.port == 8787);
        // A port changes the port, and keeps how it's published.
        assert_eq!(
            mcp_wanted(
                &McpFlags {
                    port: Some(8790),
                    ..McpFlags::default()
                },
                Some(kept.clone())
            )
            .unwrap(),
            Some(Settings {
                port: 8790,
                ..kept.clone()
            })
        );
        // An address published elsewhere takes Funnel's place.
        let url = mcp_wanted(
            &McpFlags {
                url: Some("https://mcp.example.com/".into()),
                ..McpFlags::default()
            },
            Some(kept),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            (url.funnel, url.url.as_deref()),
            (false, Some("https://mcp.example.com"))
        );
        assert!(
            mcp_wanted(
                &McpFlags {
                    url: Some("http://mcp.example.com".into()),
                    ..McpFlags::default()
                },
                None
            )
            .is_err()
        );
        assert!(
            mcp_wanted(
                &McpFlags {
                    host: Some("box".into()),
                    ..McpFlags::default()
                },
                None
            )
            .is_err()
        );
        assert_eq!(
            mcp_wanted(
                &McpFlags {
                    host: Some("0.0.0.0".into()),
                    ..McpFlags::default()
                },
                None
            )
            .unwrap()
            .unwrap()
            .host(),
            "0.0.0.0"
        );
    }

    /// The command setup ends with names the data as it was named, and offers the service only
    /// where it could run on it: a database named by `--db` isn't a data directory's.
    #[test]
    fn the_start_command_fits_how_the_data_was_named() {
        let paths = |data_dir: Option<&str>, db: Option<&str>| {
            crate::Paths::resolve(data_dir.map(PathBuf::from), db.map(PathBuf::from), None).unwrap()
        };
        assert_eq!(
            start_command(&paths(Some("/srv/fl"), None), true),
            "flotilla service install --data-dir /srv/fl (or flotilla serve --data-dir /srv/fl)"
        );
        assert_eq!(
            start_command(&paths(Some("/srv/fl"), None), false),
            "flotilla serve --data-dir /srv/fl"
        );
        assert_eq!(
            start_command(&paths(None, Some("/srv/fl/custom.db")), true),
            "flotilla serve --db /srv/fl/custom.db"
        );
        assert_eq!(
            start_command(&paths(None, None), true),
            "flotilla service install (or flotilla serve)"
        );
        // Secrets kept elsewhere: the server is told where.
        let elsewhere =
            crate::Paths::resolve(Some("/srv/fl".into()), None, Some("/srv/private".into()))
                .unwrap();
        assert_eq!(
            start_command(&elsewhere, true),
            "flotilla service install --data-dir /srv/fl --secrets-dir /srv/private (or flotilla serve --data-dir /srv/fl --secrets-dir /srv/private)"
        );
    }

    /// A terminal that answers from a script and keeps what setup said and ran.
    struct FakeTerm {
        asks: bool,
        /// Answers to yes/no questions, in order.
        yes: std::cell::RefCell<Vec<bool>>,
        /// What's pasted, in order.
        pasted: std::cell::RefCell<Vec<String>>,
        /// Whether a command run works.
        runs: bool,
        out: std::cell::RefCell<Vec<String>>,
    }

    impl FakeTerm {
        fn new(asks: bool, yes: &[bool], pasted: &[&str]) -> FakeTerm {
            FakeTerm {
                asks,
                yes: std::cell::RefCell::new(yes.to_vec()),
                pasted: std::cell::RefCell::new(pasted.iter().map(|p| p.to_string()).collect()),
                runs: true,
                out: Default::default(),
            }
        }

        fn said(&self) -> String {
            self.out.borrow().join("\n")
        }
    }

    impl Terminal for FakeTerm {
        fn asks(&self) -> bool {
            self.asks
        }
        fn yes(&self, question: &str, _: bool) -> bool {
            assert!(self.asks, "asked with no one to ask: {question}");
            self.out.borrow_mut().push(format!("? {question}"));
            let mut yes = self.yes.borrow_mut();
            assert!(!yes.is_empty(), "not expected: {question}");
            yes.remove(0)
        }
        fn secret(&self, prompt: &str) -> Result<String, String> {
            self.out.borrow_mut().push(format!("? {prompt}"));
            let mut pasted = self.pasted.borrow_mut();
            assert!(!pasted.is_empty(), "not expected: {prompt}");
            Ok(pasted.remove(0))
        }
        fn run(&self, line: &str) -> bool {
            self.out.borrow_mut().push(format!("$ {line}"));
            self.runs
        }
        fn say(&self, text: &str) {
            self.out.borrow_mut().push(text.to_string());
        }
    }

    /// Claude Code installed (or not), signing in with only the tokens it's told work.
    struct FakeClaude {
        installed: bool,
        works: Vec<&'static str>,
        tried: std::cell::RefCell<Vec<String>>,
    }

    impl FakeClaude {
        fn new(works: &[&'static str]) -> FakeClaude {
            FakeClaude {
                installed: true,
                works: works.to_vec(),
                tried: Default::default(),
            }
        }
    }

    impl doctor::Probe for FakeClaude {
        fn boat_key(&self) -> Result<Option<(String, Source)>, String> {
            unimplemented!()
        }
        fn boat_me(&self, _: &str) -> Result<(), doctor::Refusal> {
            unimplemented!()
        }
        fn boat_keys(&self, _: &str) -> Result<serde_json::Value, doctor::Refusal> {
            unimplemented!()
        }
        fn gh(&self) -> flotilla_core::github::GhStatus {
            unimplemented!()
        }
        fn github_token(&self) -> Result<String, String> {
            unimplemented!()
        }
        fn github_user(
            &self,
            _: &str,
        ) -> Result<flotilla_core::github::TokenUser, flotilla_core::github::TokenError> {
            unimplemented!()
        }
        fn github_env(&self) -> Option<&'static str> {
            unimplemented!()
        }
        fn claude_token(&self) -> Result<Option<(String, Source)>, String> {
            Ok(None)
        }
        fn claude_found(&self) -> bool {
            self.installed
        }
        fn agents(&self, token: &str) -> Result<(), doctor::ClaudeError> {
            self.tried.borrow_mut().push(token.to_string());
            if self.works.contains(&token) {
                Ok(())
            } else {
                Err(doctor::ClaudeError::Failed(
                    "`claude` failed: Invalid bearer token".into(),
                ))
            }
        }
        fn summaries(&self, _: &str) -> Result<(), doctor::ClaudeError> {
            Ok(())
        }
        fn tailscale(&self) -> Result<flotilla_core::tailscale::Status, String> {
            unimplemented!()
        }
        fn port_use(&self, _: u16) -> Result<flotilla_core::tailscale::Use, String> {
            unimplemented!()
        }
        fn vms(&self, _: &str) -> Result<Vec<flotilla_core::boat::Sandbox>, String> {
            unimplemented!()
        }
    }

    /// A secrets folder of its own, and nothing from the environment.
    fn scratch_secrets() -> (secrets::SecretStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!("flotilla-setup-{}", uuid::Uuid::new_v4()));
        let mut store = secrets::SecretStore::default().with_env(&[]);
        store.backing = secrets::Backing::Dir(dir.join("secrets"));
        (store, dir)
    }

    fn kept(store: &secrets::SecretStore) -> Option<String> {
        store.get(Name::ClaudeToken).unwrap().map(|(t, _)| t)
    }

    /// With no token, setup always offers `claude setup-token` for agents, runs it here, and
    /// keeps the token pasted once it works (asking again for one that doesn't).
    #[test]
    fn setup_offers_claude_setup_token_for_agents() {
        let (store, dir) = scratch_secrets();
        let claude = FakeClaude::new(&["sk-ant-oat01-good"]);
        let term = FakeTerm::new(
            true,
            &[true],
            &["sk-ant-oat01-bad", "", "sk-ant-oat01-good"],
        );
        assert!(agents(None, &store, &claude, &term));
        let said = term.said();
        assert!(said.contains("$ claude setup-token"), "{said}");
        assert!(said.contains("✗ Agents can't sign in"), "{said}");
        assert!(
            said.contains("✓ Ready · Claude token from what you pasted"),
            "{said}"
        );
        assert!(said.contains("Kept in "), "{said}");
        // Never the token itself.
        assert!(!said.contains("oat01"), "{said}");
        // The empty paste wasn't tried.
        assert_eq!(
            *claude.tried.borrow(),
            ["sk-ant-oat01-bad", "sk-ant-oat01-good"]
        );
        assert_eq!(kept(&store).as_deref(), Some("sk-ant-oat01-good"));

        // Run again: the one kept, kept, without making another.
        let term = FakeTerm::new(true, &[true], &[]);
        assert!(agents(None, &store, &claude, &term));
        assert!(
            !term.said().contains("$ claude setup-token"),
            "{}",
            term.said()
        );

        // Or replaced with a new one.
        let claude = FakeClaude::new(&["sk-ant-oat01-good", "sk-ant-oat01-new"]);
        let term = FakeTerm::new(true, &[false, true], &["sk-ant-oat01-new"]);
        assert!(agents(None, &store, &claude, &term));
        assert_eq!(kept(&store).as_deref(), Some("sk-ant-oat01-new"));
        // Not made after all: the old one stays.
        let term = FakeTerm::new(true, &[false, false], &[]);
        assert!(!agents(None, &store, &claude, &term));
        assert!(term.said().contains("stays"), "{}", term.said());
        assert_eq!(kept(&store).as_deref(), Some("sk-ant-oat01-new"));
        std::fs::remove_dir_all(dir).ok();
    }

    /// A token given (`--claude-token-file`, `CLAUDE_CODE_OAUTH_TOKEN`) is checked, then kept,
    /// asking nothing; without one and no one to ask, setup says what to run.
    #[test]
    fn setup_keeps_a_token_given_and_says_what_to_run_without_one() {
        let (store, dir) = scratch_secrets();
        let claude = FakeClaude::new(&["sk-ant-oat01-file"]);
        let file = dir.join("claude-token");
        let term = FakeTerm::new(false, &[], &[]);
        let given = Some((s("sk-ant-oat01-file"), Source::File(file.clone())));
        assert!(agents(given, &store, &claude, &term));
        assert!(
            term.said().contains("✓ Ready · Claude token from"),
            "{}",
            term.said()
        );
        assert_eq!(kept(&store).as_deref(), Some("sk-ant-oat01-file"));

        // One that doesn't work isn't kept, even on a terminal: the file is what was asked for.
        let term = FakeTerm::new(true, &[], &[]);
        let given = Some((s("sk-ant-oat01-stale"), Source::File(file)));
        assert!(!agents(given, &store, &claude, &term));
        assert_eq!(kept(&store).as_deref(), Some("sk-ant-oat01-file"));

        // Nothing given or kept, no one to ask: what to run.
        let (empty, dir2) = scratch_secrets();
        let term = FakeTerm::new(false, &[], &[]);
        assert!(!agents(None, &empty, &claude, &term));
        let said = term.said();
        assert!(
            said.contains("No Claude token: agents can't run")
                && said.contains("claude setup-token")
                && said.contains("--claude-token-file"),
            "{said}"
        );
        assert_eq!(kept(&empty), None);

        // No claude: install it first, and nothing's asked.
        let mut claude = FakeClaude::new(&[]);
        claude.installed = false;
        let term = FakeTerm::new(true, &[], &[]);
        assert!(!agents(None, &empty, &claude, &term));
        assert!(
            term.said().contains(doctor::CLAUDE_INSTALL),
            "{}",
            term.said()
        );
        std::fs::remove_dir_all(dir).ok();
        std::fs::remove_dir_all(dir2).ok();
    }

    /// Titles and previews use the agents' token: nothing to set up of their own.
    #[test]
    fn titles_just_check() {
        let claude = FakeClaude::new(&[]);
        let term = FakeTerm::new(true, &[], &[]);
        titles(&claude, &term, "");
        assert_eq!(term.said(), "   Off in Settings.");
        let term = FakeTerm::new(true, &[], &[]);
        titles(&claude, &term, "claude-haiku-5-5");
        assert!(
            term.said().starts_with("   ✓ Work with claude-haiku-5-5"),
            "{}",
            term.said()
        );
    }

    fn s(v: &str) -> String {
        v.to_string()
    }
}
