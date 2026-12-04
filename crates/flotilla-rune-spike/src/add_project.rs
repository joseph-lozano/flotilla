//! Add a project (`flotilla-app/src/add_project.rs`) on Rune: pick a GitHub repo gh's account
//! can see, check the setup scripts Flotilla suggests from the repo, then add it.
//!
//! The state and its rules are the GPUI view's, nearly line for line. Where GPUI emits an
//! `AddProjectEvent` for the app to turn into a server request, this pushes the `Request`
//! itself onto `out`, which the app sends.

use crate::server::Request;
use crate::theme::{self, Theme};
use crate::ui::{self, Look};
use crate::{App, fmt};
use flotilla_proto::{GhStatus, RepoInfo, SetupScript, Suggestions};
use rune::{Cursor, El, Key, KeyEvent, TextEdit, Transition, Tx, col, el, icon, row, text};
use rune_kit::Kit;
use std::collections::HashSet;

pub struct ScriptRow {
    pub id: u64,
    pub edit: TextEdit,
    pub fresh_only: bool,
}

pub struct AddProject {
    pub search: TextEdit,
    /// gh's state: the repos are its account's, so nothing loads until it's signed in.
    pub gh: GhStatus,
    /// Check again was pressed; gh hasn't answered yet.
    pub checking: bool,
    /// The pick being added is another account's (gh's changed since): if the add fails, it
    /// goes.
    pub stale_pick: bool,
    /// `None` while loading.
    pub repos: Option<Result<Vec<RepoInfo>, String>>,
    /// The list shown is last time's (or the first pages) and a fresh one is on its way.
    pub refreshing: bool,
    /// The list shown came from the cache: later pages wait for the whole new list, so it
    /// doesn't shrink while you look.
    pub cached: bool,
    /// Refreshing a cached list failed; the list stays.
    pub refresh_failed: Option<String>,
    /// Repos that are projects already (`owner/name`, lowercase).
    pub taken: HashSet<String>,
    pub selected: Option<RepoInfo>,
    pub scripts: Vec<ScriptRow>,
    next_script: u64,
    /// The picked repo has its own `.agents/setup`.
    pub agents_setup: bool,
    pub suggesting: bool,
    /// What suggesting scripts came to, once it's done: the hint under "Setup scripts" says
    /// "Suggested from the repo." only when something was (GPUI's says it whatever happened;
    /// fixed there in #23).
    pub suggested: Suggested,
    pub adding: bool,
    pub error: Option<String>,
}

impl AddProject {
    pub fn new(taken: HashSet<String>, gh: GhStatus) -> Self {
        AddProject {
            search: TextEdit::new(""),
            gh,
            checking: false,
            stale_pick: false,
            repos: None,
            refreshing: false,
            cached: false,
            refresh_failed: None,
            taken,
            selected: None,
            scripts: Vec::new(),
            next_script: 0,
            agents_setup: false,
            suggesting: false,
            suggested: Suggested::Some,
            adding: false,
            error: None,
        }
    }

    /// gh's state changed. Another account (or none): nothing of the last one's stays, and a
    /// signed-in one's repos load.
    pub fn set_gh(&mut self, gh: GhStatus, out: &mut Vec<Request>) {
        let other_account = self.gh.login() != gh.login();
        self.gh = gh;
        self.checking = false;
        if other_account {
            (
                self.repos,
                self.cached,
                self.refreshing,
                self.refresh_failed,
            ) = (None, false, false, None);
            if self.adding {
                self.stale_pick = true;
            } else {
                self.clear_pick();
            }
            if self.gh.signed_in() {
                out.extend([Request::CachedRepos, Request::ListRepos]);
            }
        }
    }

    /// Enter: in the search box, pick the first repo it shows (or, once that's picked, add
    /// it); anywhere else, Add project, if it can.
    pub fn enter(&mut self, in_search: bool, out: &mut Vec<Request>) {
        if in_search {
            let first = self.visible().into_iter().find(|r| !self.is_taken(r));
            if let Some(repo) =
                first.filter(|r| !self.selected.as_ref().is_some_and(|s| same_repo(s, r)))
            {
                return self.pick(repo, out);
            }
        }
        if !self.suggesting {
            self.add(out);
        }
    }

    /// Up and Down in the search box: the pick moves to the next repo that can be picked, as
    /// a click would pick it. Returns the row it moved to.
    pub fn step(&mut self, by: isize, out: &mut Vec<Request>) -> Option<String> {
        let rows: Vec<RepoInfo> = self
            .visible()
            .into_iter()
            .filter(|r| !self.is_taken(r))
            .collect();
        if rows.is_empty() || self.adding {
            return None;
        }
        let at = self
            .selected
            .as_ref()
            .and_then(|s| rows.iter().position(|r| same_repo(r, s)));
        let next = match at {
            Some(i) => (i as isize + by).clamp(0, rows.len() as isize - 1) as usize,
            None if by > 0 => 0,
            None => rows.len() - 1,
        };
        let repo = rows[next].clone();
        let key = row_key(&repo);
        self.pick(repo, out);
        Some(key)
    }

    /// Last time's list, shown while a fresh one loads.
    pub fn set_cached(&mut self, repos: Vec<RepoInfo>) {
        // The fresh list beat it here: keep that one.
        if matches!(self.repos, Some(Ok(_))) && !self.refreshing {
            return;
        }
        // No list last time: the server says so with an empty one. Taken as a list, a first
        // fetch that failed would read as a failed refresh of it ("No repos on this GitHub
        // account", "Couldn't refresh") instead of the error and Try again. (GPUI's dialog
        // does that.)
        if repos.is_empty() {
            return;
        }
        self.repos = Some(Ok(repos));
        self.cached = true;
        self.refreshing = true;
    }

    /// The list so far (`done` false: more pages coming) or all of it, for `login`'s account
    /// (one that isn't gh's now is dropped).
    pub fn set_repos(
        &mut self,
        repos: Result<Vec<RepoInfo>, String>,
        done: bool,
        login: Option<&str>,
    ) {
        if login.is_some() && login != self.gh.login() {
            return;
        }
        let showing = matches!(self.repos, Some(Ok(_)));
        match repos {
            // A first load shows pages as they come; a cached list waits for the whole one.
            Ok(_) if !done && self.cached => {}
            Ok(list) => {
                // The pick survives a fresh list: the same repo's new record (its pushed time
                // has moved on), or gone once a whole list doesn't have it.
                match rebind(self.selected.as_ref(), &list, done) {
                    Some(Some(r)) => self.selected = Some(r),
                    Some(None) if !self.adding => self.clear_pick(),
                    _ => {}
                }
                self.repos = Some(Ok(list));
                self.refreshing = !done;
                self.refresh_failed = None;
            }
            Err(e) if showing => {
                self.refreshing = false;
                self.refresh_failed = Some(e);
            }
            Err(e) => {
                self.repos = Some(Err(e));
                self.refreshing = false;
            }
        }
    }

    /// Suggestions for `repo` arrived; ignored if another repo is picked by now.
    pub fn set_suggestions(&mut self, repo: &str, result: Result<Suggestions, String>) {
        if self.selected.as_ref().map(RepoInfo::full_name).as_deref() != Some(repo) {
            return;
        }
        self.suggesting = false;
        match result {
            Ok(s) => {
                self.agents_setup = s.agents_setup;
                self.suggested = if s.scripts.is_empty() {
                    Suggested::None
                } else {
                    Suggested::Some
                };
                self.scripts.clear();
                for s in s.scripts {
                    self.push_script(&s.command, s.fresh_only);
                }
            }
            // Not worth blocking on: the user can type scripts.
            Err(e) => {
                self.suggested = Suggested::Failed;
                self.error = Some(format!("Couldn't read the repo to suggest scripts: {e}"));
            }
        }
    }

    pub fn failed(&mut self, error: String) {
        self.adding = false;
        if std::mem::take(&mut self.stale_pick) {
            self.clear_pick();
        }
        self.error = Some(error);
    }

    /// No repo picked, nor its scripts.
    fn clear_pick(&mut self) {
        self.selected = None;
        self.scripts.clear();
        (self.agents_setup, self.suggesting, self.error) = (false, false, None);
        self.suggested = Suggested::Some;
    }

    fn push_script(&mut self, command: &str, fresh_only: bool) -> u64 {
        self.next_script += 1;
        let id = self.next_script;
        let edit = TextEdit::new(command);
        self.scripts.push(ScriptRow {
            id,
            edit,
            fresh_only,
        });
        id
    }

    /// Add a script: an empty row, to type in.
    pub fn add_script(&mut self) -> u64 {
        self.push_script("", false)
    }

    pub fn remove_script(&mut self, id: u64) {
        self.scripts.retain(|r| r.id != id);
    }

    pub fn toggle_fresh_only(&mut self, id: u64) {
        if let Some(r) = self.scripts.iter_mut().find(|r| r.id == id) {
            r.fresh_only = !r.fresh_only;
        }
    }

    pub fn script_edit(&mut self, id: u64) -> Option<&mut TextEdit> {
        self.scripts
            .iter_mut()
            .find(|r| r.id == id)
            .map(|r| &mut r.edit)
    }

    pub fn check_gh(&mut self, out: &mut Vec<Request>) {
        self.checking = true;
        out.push(Request::CheckGitHub);
    }

    pub fn retry(&mut self, out: &mut Vec<Request>) {
        self.repos = None;
        self.cached = false;
        out.push(Request::ListRepos);
    }

    pub fn pick(&mut self, repo: RepoInfo, out: &mut Vec<Request>) {
        if self.adding || self.selected.as_ref().is_some_and(|s| same_repo(s, &repo)) {
            return;
        }
        self.scripts.clear();
        self.agents_setup = false;
        self.error = None;
        self.suggesting = true;
        out.push(Request::Suggest(repo.clone()));
        self.selected = Some(repo);
    }

    pub fn add(&mut self, out: &mut Vec<Request>) {
        let Some(repo) = self.selected.clone() else {
            return;
        };
        if self.adding || !self.gh.signed_in() {
            return;
        }
        let scripts = self
            .scripts
            .iter()
            .map(|r| SetupScript {
                command: r.edit.text.trim().to_string(),
                fresh_only: r.fresh_only,
            })
            .filter(|s| !s.command.is_empty())
            .collect();
        self.adding = true;
        self.error = None;
        out.push(Request::AddProject { repo, scripts });
    }

    pub fn can_add(&self) -> bool {
        self.selected.is_some() && !self.adding && !self.suggesting && self.gh.signed_in()
    }

    fn is_taken(&self, r: &RepoInfo) -> bool {
        self.taken.contains(&r.full_name().to_lowercase())
    }

    pub fn visible(&self) -> Vec<RepoInfo> {
        let q = self.search.text.trim().to_lowercase();
        let Some(Ok(repos)) = &self.repos else {
            return vec![];
        };
        repos
            .iter()
            .filter(|r| q.is_empty() || r.full_name().to_lowercase().contains(&q))
            .take(50)
            .cloned()
            .collect()
    }

    /// Nothing yet, or an empty list that's last time's: the fresh one is on its way.
    fn loading(&self) -> bool {
        match &self.repos {
            None => true,
            Some(Ok(list)) => list.is_empty() && self.refreshing,
            Some(Err(_)) => false,
        }
    }
}

/// What suggesting setup scripts came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Suggested {
    /// Some scripts (or not done, or nothing picked).
    Some,
    /// The repo has none to suggest.
    None,
    /// The repo couldn't be read.
    Failed,
}

fn same_repo(a: &RepoInfo, b: &RepoInfo) -> bool {
    a.full_name().eq_ignore_ascii_case(&b.full_name())
}

fn row_key(r: &RepoInfo) -> String {
    format!("repo/{}", r.full_name().to_lowercase())
}

/// What a fresh repo list does to the pick: `Some(Some(r))` the same repo's new record,
/// `Some(None)` gone (only once the list is complete), `None` nothing to change.
pub fn rebind(
    selected: Option<&RepoInfo>,
    list: &[RepoInfo],
    done: bool,
) -> Option<Option<RepoInfo>> {
    let picked = selected?;
    match list.iter().find(|r| same_repo(r, picked)) {
        Some(r) => Some(Some(r.clone())),
        None if done => Some(None),
        // A list still loading may not have reached it yet.
        None => None,
    }
}

// ---- The view ----------------------------------------------------------------------------
//
// As GPUI lays it out: a column 12 apart (`gap_3`) of the search field (32 high), the list or
// what stands in for it, the pick's details (8 apart), the error and the buttons. Text in
// `div`s keeps GPUI's default line height (23 for `text_sm`, 19 for `text_xs`).

/// Rows slide down a little as they fade in, and back up as they go.
fn row_motion() -> Transition {
    Transition::offset(0.0, -6.0).combined(Transition::opacity())
}

fn note(t: &Theme, s: impl Into<String>) -> El {
    text(s.into()).font(theme::XS).color(t.muted)
}

/// The dialog's body: everything under its title.
pub fn body(d: &AddProject, k: &Kit, t: &Theme, now: i64) -> El {
    let loading = d.loading();
    let list: El = match &d.repos {
        // The repos are gh's account's: it says what to do first.
        _ if !d.gh.signed_in() => match d.gh {
            GhStatus::Unknown => note(t, "Checking the GitHub CLI…").key("gh-checking"),
            _ => col()
                .key("gh")
                .w_full()
                .gap(8.0)
                .child(
                    text(d.gh.message())
                        .font(theme::SM)
                        .color(t.foreground)
                        .wrap()
                        .w_full(),
                )
                .child(
                    row().child(
                        // GPUI's label stays while it checks: the button only dims and waits.
                        ui::Button::new("Check again", Look::Outline)
                            .loading(d.checking)
                            .on_press(|s: &mut App, _| s.dialog_do(|d, out| d.check_gh(out)))
                            .build(k, t)
                            .key("check-gh"),
                    ),
                ),
        },
        _ if loading => note(t, "Loading your repos…").key("loading"),
        Some(Err(e)) => col()
            .key("repos-failed")
            .w_full()
            .gap(8.0)
            .child(
                text(e.clone())
                    .font(theme::SM)
                    .color(t.danger)
                    .wrap()
                    .w_full(),
            )
            .child(
                row().child(
                    ui::Button::new("Try again", Look::Outline)
                        .on_press(|s: &mut App, _| s.dialog_do(|d, out| d.retry(out)))
                        .build(k, t)
                        .key("retry-repos"),
                ),
            ),
        Some(Ok(_)) => repo_list(d, k, t, now),
        None => unreachable!("loading"),
    };

    let search = d.gh.signed_in().then(|| {
        let suffix = if d.refreshing && !loading {
            Some(note(t, "Refreshing…").key("refreshing"))
        } else {
            d.refresh_failed.as_ref().map(|e| {
                note(t, "Couldn't refresh")
                    .key("refresh-failed")
                    .help(e.clone())
                    // GPUI hangs a `div`'s tooltip under the pointer, not over it.
                    .help_side(rune::Side::Bottom)
            })
        };
        let field = ui::editor(&d.search, "Search your repos", "Search your repos", t)
            .animate_edit_layout()
            .on_edit(|s: &mut App| s.search_edit())
            .on_submit(|s: &mut App, tx: &mut Tx| {
                s.dialog_do(|d, out| d.enter(true, out));
                tx.request_poll();
            })
            .on_input_key(|s: &mut App, ev: &KeyEvent, tx: &mut Tx| {
                let by = match ev.key {
                    Key::Down => 1,
                    Key::Up => -1,
                    _ => return false,
                };
                let mut moved = None;
                s.dialog_do(|d, out| moved = d.step(by, out));
                if let Some(key) = moved {
                    tx.scroll_into_view(key);
                }
                true
            })
            .key("search")
            .autofocus();
        ui::field_box(field, Some(&ui::SEARCH), suffix, t, d.search.focused, false)
            .key("search-box")
    });

    let details = d.selected.as_ref().map(|repo| details(d, repo, k, t));
    let error = d.error.as_ref().map(|e| {
        // `h_flex().gap_1().items_start()`, the icon `xsmall` (12) 2 down.
        row()
            .key("error")
            .w_full()
            .gap(4.0)
            .items_start()
            .child(icon(&ui::TRIANGLE_ALERT, 12.0).color(t.danger).mt(2.0))
            .child(
                text(e.clone())
                    .font(theme::SM)
                    .color(t.danger)
                    .wrap()
                    .grow(1.0)
                    .shrink(),
            )
            .transition(row_motion())
    });

    let actions = row()
        .key("actions")
        .w_full()
        .gap(8.0)
        .justify_end()
        .child(
            ui::Button::new("Cancel", Look::Outline)
                .on_press(|s: &mut App, _| s.close_dialog())
                .build(k, t)
                .key("cancel"),
        )
        .child(
            ui::Button::new(
                if d.adding { "Adding…" } else { "Add project" },
                Look::Primary,
            )
            .loading(d.adding)
            // As GPUI's: disabled while it adds, too.
            .disabled(!d.can_add())
            .on_press(|s: &mut App, tx: &mut Tx| {
                s.dialog_do(|d, out| d.add(out));
                tx.request_poll();
            })
            .build(k, t)
            .key("add")
            // Enter where nothing else takes it (a field submits, a focused button presses
            // itself) adds, as GPUI's dialog does. GPUI adds even with Cancel focused; here
            // Cancel takes its own Enter.
            .default_button(),
        );

    col()
        .key("add-project-body")
        .w_full()
        .shrink()
        .min_h(0.0)
        .gap(12.0)
        .children(search)
        .child(list)
        .children(details)
        .children(error)
        .child(actions)
}

fn repo_list(d: &AddProject, _k: &Kit, t: &Theme, now: i64) -> El {
    let rows = d.visible();
    let empty = rows.is_empty();
    let query = !d.search.text.trim().is_empty();
    // `max_h(220)`, `rounded_md`, `border_1`, `p_1`; the rows touch.
    let mut list = col()
        .key("repo-list")
        .w_full()
        .max_h(220.0)
        .radius(ui::RADIUS)
        .border(1.0, t.border)
        .padding(5.0);
    for (i, r) in rows.into_iter().enumerate() {
        let taken = d.is_taken(&r);
        let selected = d.selected.as_ref().is_some_and(|s| same_repo(s, &r));
        let when = r
            .pushed_at
            .as_deref()
            .and_then(fmt::iso_to_ms)
            .map(|ms| format!(" · pushed {}", fmt::ago_phrase(ms, now)))
            .unwrap_or_default();
        // The list doesn't say a repo's default branch (a cached one may).
        let branch = if r.default_branch.is_empty() {
            String::new()
        } else {
            format!(" · {}", r.default_branch)
        };
        let meta = format!(
            "{}{branch}{when}",
            if r.private { "private" } else { "public" }
        );
        // `h_flex().gap_2().px_2().py_1().rounded_md()`.
        let mut e = row()
            .key(row_key(&r))
            .role("option")
            .label(r.full_name())
            .w_full()
            .gap(8.0)
            .px(8.0)
            .py(4.0)
            .center_y()
            .radius(ui::RADIUS)
            .child(
                text(r.full_name())
                    .font(theme::SM_SEMIBOLD)
                    .color(t.foreground),
            )
            .child(
                text(meta)
                    .font(theme::XS)
                    .color(t.muted)
                    .truncate()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0),
            )
            // Each list's rows come in one after another; a filter brings back only a few.
            .transition(row_motion())
            .enter_delay((i.min(10) as f32) * 0.018);
        if selected {
            e = e.fill(t.accent);
        }
        if taken {
            e = e.opacity(0.5).child(note(t, "added"));
        } else {
            if !selected {
                e = e.hover_fill(t.hover).cursor(Cursor::Pointer);
            }
            // As in GPUI, picking leaves the search field focused, to type on or press Enter.
            e = e
                .preserve_focus_on_press(true)
                .on_press(move |s: &mut App| s.dialog_do(|d, out| d.pick(r.clone(), out)));
        }
        list = list.child(e);
    }
    if empty {
        list = list.child(col().key("no-repos").padding(8.0).child(note(
            t,
            if query {
                "No matching repos"
            } else {
                "No repos on this GitHub account"
            },
        )));
    }
    list.scroll(rune::ScrollSpec::default()).shrink().min_h(0.0)
}

fn details(d: &AddProject, repo: &RepoInfo, k: &Kit, t: &Theme) -> El {
    let hint = if d.suggesting {
        note(t, "Suggesting scripts…").key("suggesting")
    } else if d.agents_setup {
        note(t, "Runs .agents/setup. Scripts here run first.").key("hint-agents")
    } else {
        let hint = match d.suggested {
            Suggested::Some => "Suggested from the repo.",
            Suggested::None => "None found in the repo.",
            // The error below says why.
            Suggested::Failed => "None suggested.",
        };
        note(t, hint).key("hint")
    };
    let rows = d.scripts.iter().map(|r| {
        let id = r.id;
        let input = ui::editor(&r.edit, "e.g. npm ci", "Setup script", t)
            .on_edit(move |s: &mut App| s.script_edit(id))
            .on_submit(|s: &mut App, tx: &mut Tx| {
                s.dialog_do(|d, out| d.enter(false, out));
                tx.request_poll();
            })
            .key(format!("script/{id}/input"));
        // `h_flex().gap_2()`: the field grows, then the checkbox and a ghost ✕.
        row()
            .key(format!("script/{id}"))
            .w_full()
            .gap(8.0)
            .center_y()
            .child(el().grow(1.0).shrink().min_w(0.0).child(ui::field_box(
                input,
                None,
                None,
                t,
                r.edit.focused,
                true,
            )))
            .child(
                ui::checkbox("From scratch only", r.fresh_only, t, move |s: &mut App| {
                    s.dialog_do(|d, _| d.toggle_fresh_only(id))
                })
                .key(format!("script/{id}/fresh")),
            )
            .child(
                ui::Button::icon_only(&ui::X, Look::Ghost)
                    .size(ui::Size::XSmall)
                    .help("Remove")
                    .on_press(move |s: &mut App, _| s.dialog_do(|d, _| d.remove_script(id)))
                    .build(k, t)
                    .key(format!("script/{id}/remove")),
            )
            .transition(row_motion())
    });
    col()
        .key("details")
        .w_full()
        .gap(8.0)
        .child(
            text(repo.full_name())
                .font(theme::SM_SEMIBOLD)
                .color(t.foreground)
                .key("picked-name"),
        )
        .child(
            text("Setup scripts")
                .font(theme::SM_SEMIBOLD)
                .color(t.foreground),
        )
        .child(hint)
        .children(rows)
        .child(
            row().child(
                ui::Button::new("Add a script", Look::Ghost)
                    .icon(&ui::PLUS)
                    .disabled(d.suggesting)
                    // The new row's field takes focus, to type in.
                    .on_press(|s: &mut App, tx: &mut Tx| {
                        let mut id = None;
                        s.dialog_do(|d, _| id = Some(d.add_script()));
                        if let Some(id) = id {
                            tx.focus(format!("script/{id}/input"), false);
                        }
                    })
                    .build(k, t)
                    .key("add-script"),
            ),
        )
        .transition(row_motion())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::{repos, signed_in};

    fn repo(name: &str, pushed: &str) -> RepoInfo {
        RepoInfo {
            owner: "acme".into(),
            name: name.into(),
            private: true,
            default_branch: "main".into(),
            pushed_at: Some(pushed.into()),
            description: None,
        }
    }

    #[test]
    fn a_pick_survives_a_fresh_list() {
        let picked = repo("web", "2026-10-30T10:00:00Z");
        // The refresh moved its pushed time on: the pick takes the new record.
        let fresh = [
            repo("api", "2026-10-30T11:00:00Z"),
            repo("web", "2026-10-30T12:00:00Z"),
        ];
        assert_eq!(
            rebind(Some(&picked), &fresh, true),
            Some(Some(fresh[1].clone()))
        );
        // Not in a page that's still loading: leave it.
        assert_eq!(rebind(Some(&picked), &fresh[..1], false), None);
        // Not in the whole list: it's gone.
        assert_eq!(rebind(Some(&picked), &fresh[..1], true), Some(None));
        assert_eq!(rebind(None, &fresh, true), None);
    }

    fn dialog() -> AddProject {
        let mut d = AddProject::new(["joseph-lozano/flotilla".to_string()].into(), signed_in());
        d.set_repos(Ok(repos(0)), true, Some(crate::server::LOGIN));
        d
    }

    #[test]
    fn enter_picks_the_first_match_then_adds_it() {
        let mut d = dialog();
        let mut out = Vec::new();
        d.search = TextEdit::new("flo");
        // joseph-lozano/flotilla is taken: Enter skips it.
        d.enter(true, &mut out);
        assert_eq!(
            d.selected.as_ref().map(RepoInfo::full_name).as_deref(),
            Some("acme/flotilla-website")
        );
        assert!(matches!(out.as_slice(), [Request::Suggest(_)]));
        // Not while suggesting.
        d.enter(true, &mut out);
        assert!(!d.adding);
        d.set_suggestions(
            "acme/flotilla-website",
            Ok(Suggestions {
                scripts: vec![SetupScript::every("npm ci"), SetupScript::every("  ")],
                agents_setup: false,
            }),
        );
        d.enter(true, &mut out);
        assert!(d.adding);
        // Blank scripts aren't sent.
        assert!(matches!(&out[1], Request::AddProject { scripts, .. } if scripts.len() == 1));
    }

    #[test]
    fn arrows_skip_taken_rows_and_stop_at_the_ends() {
        let mut d = dialog();
        let mut out = Vec::new();
        assert_eq!(d.step(1, &mut out).as_deref(), Some("repo/anomalyco/rune"));
        assert_eq!(d.step(-1, &mut out).as_deref(), Some("repo/anomalyco/rune"));
        d.search = TextEdit::new("acme");
        // The pick isn't in the filtered list: Down starts from the top.
        assert_eq!(
            d.step(1, &mut out).as_deref(),
            Some("repo/acme/flotilla-website")
        );
        assert_eq!(d.step(1, &mut out).as_deref(), Some("repo/acme/webhooks"));
    }

    #[test]
    fn suggestions_for_an_old_pick_are_dropped() {
        let mut d = dialog();
        let mut out = Vec::new();
        let rune = d.visible()[1].clone();
        let zed = d.visible()[5].clone();
        d.pick(rune, &mut out);
        d.pick(zed, &mut out);
        d.set_suggestions(
            "anomalyco/rune",
            Ok(Suggestions {
                scripts: vec![SetupScript::every("cargo fetch")],
                agents_setup: false,
            }),
        );
        assert!(d.scripts.is_empty() && d.suggesting);
        d.set_suggestions("zed-industries/zed", Err("HTTP 404".into()));
        assert!(!d.suggesting);
        assert_eq!(d.suggested, Suggested::Failed);
        assert!(d.error.as_deref().is_some_and(|e| e.ends_with("HTTP 404")));
    }

    #[test]
    fn another_account_drops_the_list_and_the_pick() {
        let mut d = dialog();
        let mut out = Vec::new();
        d.step(1, &mut out);
        out.clear();
        d.set_gh(
            GhStatus::SignedIn {
                login: "octocat".into(),
                version: "2.83.1".into(),
                scopes: vec![],
            },
            &mut out,
        );
        assert!(d.repos.is_none() && d.selected.is_none());
        assert_eq!(out, [Request::CachedRepos, Request::ListRepos]);
        // A list for the last account, arriving late, is dropped.
        d.set_repos(Ok(repos(0)), true, Some(crate::server::LOGIN));
        assert!(d.repos.is_none());
    }

    #[test]
    fn with_no_cache_a_failed_first_fetch_offers_try_again() {
        let mut d = AddProject::new(HashSet::new(), signed_in());
        // No list last time.
        d.set_cached(Vec::new());
        assert!(d.loading());
        d.set_repos(Err("gh: HTTP 502".into()), true, None);
        assert!(matches!(&d.repos, Some(Err(e)) if e == "gh: HTTP 502"));
        assert!(d.refresh_failed.is_none());
        let mut out = Vec::new();
        d.retry(&mut out);
        assert!(d.loading());
        assert_eq!(out, [Request::ListRepos]);
    }

    #[test]
    fn a_cached_list_waits_for_the_whole_fresh_one() {
        let mut d = AddProject::new(HashSet::new(), signed_in());
        d.set_cached(repos(0)[..3].to_vec());
        assert!(d.refreshing && !d.loading());
        // A first page doesn't replace it.
        d.set_repos(Ok(repos(0)[..1].to_vec()), false, None);
        assert_eq!(d.visible().len(), 3);
        d.set_repos(Ok(repos(0)), true, None);
        assert_eq!(d.visible().len(), 10);
        assert!(!d.refreshing);
        // A failed refresh keeps the list and says so.
        d.set_repos(Err("offline".into()), true, None);
        assert_eq!(d.visible().len(), 10);
        assert_eq!(d.refresh_failed.as_deref(), Some("offline"));
    }
}
