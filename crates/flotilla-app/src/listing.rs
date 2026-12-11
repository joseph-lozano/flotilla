//! Which threads the sidebar lists, under which group and in which order: one pass over
//! plain data. The sidebar draws it; the keyboard walks it (⌘1–⌘9, ⌘⇧[ / ⌘⇧], ⌘⇧S); the
//! app reads it for the rows that moved, the row an open thread is listed under, and which
//! group to unfold to reveal it.
//!
//! A thread another handed work to is listed under that one, indented, as a tree: the threads
//! a row handed work to come right after it, in the order they were handed it, and theirs after
//! each of them. They show under the group the top row shows in, whatever their own activity,
//! and fold away with it (see `Inputs::collapsed_hand_offs`).

use crate::app::NO_PROJECT;
use flotilla_proto::{Activity, ThreadSummary};
use std::collections::{BTreeSet, HashMap, HashSet};

/// The groups, top to bottom.
pub const GROUPS: [Activity; 4] = [
    Activity::Unread,
    Activity::Idle,
    Activity::Working,
    Activity::Archived,
];

/// What the listing is made from (the app's own fields).
pub struct Inputs<'a> {
    /// Every thread's row, newest activity first.
    pub summaries: &'a [ThreadSummary],
    /// Threads handed their task by another: child id → parent id.
    pub parents: &'a HashMap<String, String>,
    /// Threads waiting on an answer from a thread they handed work to.
    pub waiting: &'a HashSet<String>,
    /// Rows held in the group they were in (see `FlotillaApp::held`).
    pub held: &'a HashMap<String, Activity>,
    /// The sidebar's filter: projects (and `NO_PROJECT`) whose threads are hidden.
    pub hidden_projects: &'a BTreeSet<String>,
    /// Threads whose hand-offs are folded away: the rows nested under them aren't shown.
    pub collapsed_hand_offs: &'a HashSet<String>,
}

/// A row the sidebar lists.
pub struct Listed<'a> {
    pub summary: &'a ThreadSummary,
    /// It was handed its task by another thread.
    pub handed: bool,
    /// That thread, when the sidebar has it: the row it's nested under, or for an archived
    /// one (listed under Archived on its own), the one the row names.
    pub parent: Option<&'a ThreadSummary>,
    /// Another thread has its title: started from one prompt on several models, before their
    /// own titles are written.
    pub twin: bool,
    /// How far it's nested: 0 for a top row, 1 under the thread that handed it work, 2 under
    /// the one that handed that one work, and so on.
    pub depth: usize,
    /// The guide lines beside a nested row, one for each level above it (`depth` of them),
    /// the last the one it branches from: whether that level's line goes on below this row
    /// (a row further down hangs from it).
    pub guides: Vec<bool>,
    /// How many threads it handed work to: the rows nested right under it.
    pub hand_offs: usize,
    /// Those rows are folded away.
    pub collapsed: bool,
    /// Folded away, one of them (or one nested deeper) is unread.
    pub folded_unread: bool,
}

pub struct Listing<'a> {
    by_id: HashMap<&'a str, &'a ThreadSummary>,
    /// Threads listed under the one that handed them work: id → that one's id.
    nested_in: HashMap<&'a str, &'a str>,
    /// Every thread's group, listed or not.
    groups: HashMap<&'a str, Activity>,
    /// The rows shown, group by group in `GROUPS`' order (not those folded away).
    rows: [Vec<Listed<'a>>; 4],
    /// Each group's threads, with those folded away.
    counts: [usize; 4],
}

impl<'a> Listing<'a> {
    pub fn build(i: Inputs<'a>) -> Listing<'a> {
        let mut by_id: HashMap<&str, &ThreadSummary> = HashMap::with_capacity(i.summaries.len());
        for s in i.summaries {
            by_id.entry(s.thread.id.as_str()).or_insert(s);
        }
        let nested_in = nesting(i.parents, &by_id);
        // The threads each one handed work to, in the order it handed it.
        let mut hand_offs: HashMap<&str, Vec<&ThreadSummary>> = HashMap::new();
        for s in i.summaries {
            if let Some(p) = nested_in.get(s.thread.id.as_str()) {
                hand_offs.entry(p).or_default().push(s);
            }
        }
        for v in hand_offs.values_mut() {
            v.sort_by(|a, b| {
                (a.thread.created_at.as_str(), a.thread.id.as_str())
                    .cmp(&(b.thread.created_at.as_str(), b.thread.id.as_str()))
            });
        }
        let mut titles: HashMap<&str, usize> = HashMap::new();
        for s in i.summaries {
            *titles.entry(s.thread.title.as_str()).or_default() += 1;
        }
        // A nested thread shows in its top row's group.
        let top = |id: &'a str| -> &'a str {
            let mut at = id;
            while let Some(p) = nested_in.get(at) {
                at = p;
            }
            at
        };
        let groups: HashMap<&str, Activity> = i
            .summaries
            .iter()
            .map(|s| {
                let id = s.thread.id.as_str();
                let shown = by_id.get(top(id)).copied().unwrap_or(s);
                (id, shown_group(shown, i.held, i.waiting))
            })
            .collect();
        let mut tops: [Vec<&ThreadSummary>; 4] = Default::default();
        for s in i.summaries {
            if nested_in.contains_key(s.thread.id.as_str()) || !in_filter(s, i.hidden_projects) {
                continue;
            }
            if let Some(at) = GROUPS
                .iter()
                .position(|g| *g == shown_group(s, i.held, i.waiting))
            {
                tops[at].push(s);
            }
        }
        // Working ones by when they started, so they hold still while their events come in;
        // the rest by activity (as they came).
        tops[2].sort_by_key(|s| std::cmp::Reverse(s.turn_started_ms.unwrap_or(s.last_activity_ms)));
        let mut tree = Tree {
            by_id: &by_id,
            parents: i.parents,
            hand_offs: &hand_offs,
            titles: &titles,
            collapsed: i.collapsed_hand_offs,
            rows: Vec::new(),
            count: 0,
        };
        let mut rows: [Vec<Listed>; 4] = Default::default();
        let mut counts = [0; 4];
        for (at, tops) in tops.into_iter().enumerate() {
            for s in tops {
                tree.add(s, Vec::new(), false);
            }
            rows[at] = std::mem::take(&mut tree.rows);
            counts[at] = std::mem::take(&mut tree.count);
        }
        Listing {
            by_id,
            nested_in,
            groups,
            rows,
            counts,
        }
    }

    /// A group's rows, in the order they're drawn (not those folded away).
    pub fn group(&self, group: Activity) -> &[Listed<'a>] {
        GROUPS
            .iter()
            .position(|g| *g == group)
            .map_or(&[], |at| self.rows[at].as_slice())
    }

    /// How many threads a group lists, with those folded away.
    pub fn count(&self, group: Activity) -> usize {
        GROUPS
            .iter()
            .position(|g| *g == group)
            .map_or(0, |at| self.counts[at])
    }

    /// The rows shown, in order, with the group each shows under, leaving out collapsed groups
    /// and rows folded away.
    pub fn visible(&self, collapsed: &HashSet<Activity>) -> Vec<(String, Activity)> {
        GROUPS
            .into_iter()
            .filter(|g| !collapsed.contains(g))
            .flat_map(|g| {
                self.group(g)
                    .iter()
                    .map(move |l| (l.summary.thread.id.clone(), g))
            })
            .collect()
    }

    /// The group a thread shows in (listed or not: a thread hidden by the filter still has
    /// one). A nested thread shows in its top row's.
    pub fn shown_group(&self, id: &str) -> Option<Activity> {
        self.groups.get(id).copied()
    }

    /// Every thread's group, to spot the rows that moved.
    pub fn groups(&self) -> HashMap<String, Activity> {
        self.groups
            .iter()
            .map(|(id, g)| (id.to_string(), *g))
            .collect()
    }

    pub fn summary(&self, id: &str) -> Option<&'a ThreadSummary> {
        self.by_id.get(id).copied()
    }

    /// The row that stands for thread `id`: its own, or for one folded away under the thread
    /// that handed it work, the nearest row above it that's shown.
    pub fn row_for(&self, id: &str) -> String {
        let shown = |at: &str| {
            self.rows
                .iter()
                .flatten()
                .any(|l| l.summary.thread.id == at)
        };
        let mut at = id;
        while !shown(at)
            && let Some(p) = self.nested_in.get(at)
        {
            at = p;
        }
        if shown(at) { at } else { id }.to_string()
    }

    /// The threads `id` is nested under, nearest first: unfolded, its row shows.
    pub fn nested_under(&self, id: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut at = id;
        while let Some(p) = self.nested_in.get(at) {
            out.push(p.to_string());
            at = p;
        }
        out
    }
}

/// Where each thread another handed work to is listed: under that one while it's there, as a
/// tree. One archived or expired is under Archived on its own, as is one whose hand-offs come
/// back round to itself (which can't happen, but would hide them all). Under an archived one
/// (brought back by itself), it's a row of its own: Archived starts folded, and would hide it.
fn nesting<'a>(
    parents: &HashMap<String, String>,
    present: &HashMap<&'a str, &'a ThreadSummary>,
) -> HashMap<&'a str, &'a str> {
    let mut nested: HashMap<&str, &str> = present
        .iter()
        .filter(|(_, s)| !matches!(s.activity, Activity::Archived | Activity::Expired))
        .filter_map(|(id, _)| {
            let p = parents.get(*id)?;
            present
                .get_key_value(p.as_str())
                .filter(|(_, p)| !matches!(p.activity, Activity::Archived | Activity::Expired))
                .map(|(p, _)| (*id, *p))
        })
        .collect();
    let looped: Vec<&str> = nested
        .keys()
        .copied()
        .filter(|id| {
            let mut at = *id;
            for _ in 0..nested.len() {
                match nested.get(at) {
                    Some(p) if p == id => return true,
                    Some(p) => at = p,
                    None => return false,
                }
            }
            false
        })
        .collect();
    for id in looped {
        nested.remove(id);
    }
    nested
}

/// One group's rows, laid out as a tree.
struct Tree<'a, 'b> {
    by_id: &'b HashMap<&'a str, &'a ThreadSummary>,
    parents: &'b HashMap<String, String>,
    hand_offs: &'b HashMap<&'a str, Vec<&'a ThreadSummary>>,
    titles: &'b HashMap<&'a str, usize>,
    collapsed: &'b HashSet<String>,
    rows: Vec<Listed<'a>>,
    count: usize,
}

impl<'a> Tree<'a, '_> {
    /// `s`'s row (unless it's `folded` away), then the rows nested under it. Returns whether
    /// any of them is unread.
    fn add(&mut self, s: &'a ThreadSummary, guides: Vec<bool>, folded: bool) -> bool {
        self.count += 1;
        let id = s.thread.id.as_str();
        let under = self.hand_offs.get(id).map_or(&[][..], |v| v.as_slice());
        let collapsed = !under.is_empty() && self.collapsed.contains(id);
        let at = self.rows.len();
        if !folded {
            let parent = self.parents.get(id);
            self.rows.push(Listed {
                summary: s,
                handed: parent.is_some(),
                parent: parent.and_then(|p| self.by_id.get(p.as_str()).copied()),
                twin: self
                    .titles
                    .get(s.thread.title.as_str())
                    .is_some_and(|n| *n > 1),
                depth: guides.len(),
                guides: guides.clone(),
                hand_offs: under.len(),
                collapsed,
                folded_unread: false,
            });
        }
        let mut unread = false;
        for (n, child) in under.iter().enumerate() {
            let mut g = guides.clone();
            g.push(n + 1 < under.len());
            unread |= self.add(child, g, folded || collapsed);
        }
        if !folded && collapsed {
            self.rows[at].folded_unread = unread;
        }
        unread || s.activity == Activity::Unread
    }
}

/// Whether a thread shows under the sidebar's project filter.
fn in_filter(s: &ThreadSummary, hidden: &BTreeSet<String>) -> bool {
    !hidden.contains(s.thread.repo_project_id.as_deref().unwrap_or(NO_PROJECT))
}

/// The group a thread shows in: its activity's (expired threads sit with the archived ones),
/// except for rows held where they were so no row moves out from under you: opened unread,
/// it stays under Unread; its turn just ended, under Working. Waiting on a thread it handed
/// work to, it's still at work, beside it.
fn shown_group(
    s: &ThreadSummary,
    held: &HashMap<String, Activity>,
    waiting: &HashSet<String>,
) -> Activity {
    match (held.get(&s.thread.id), s.activity) {
        (Some(Activity::Unread), Activity::Idle) => Activity::Unread,
        (Some(Activity::Working), Activity::Idle | Activity::Unread) => Activity::Working,
        (_, Activity::Idle) if waiting.contains(&s.thread.id) => Activity::Working,
        (_, Activity::Expired) => Activity::Archived,
        (_, a) => a,
    }
}

#[cfg(test)]
mod tests {
    use super::{GROUPS, Inputs, Listing};
    use Activity::*;
    use flotilla_proto::{Activity, Thread, ThreadState, ThreadSummary};
    use std::collections::{BTreeSet, HashMap, HashSet};

    fn row(id: &str, activity: Activity) -> ThreadSummary {
        let thread = Thread {
            id: id.into(),
            environment_id: None,
            environment_name: None,
            title: format!("Title {id}"),
            sandbox_id: Some("bx_1".into()),
            conversation_id: None,
            provider: "claude-code".into(),
            model: "haiku".into(),
            effort: None,
            fast: false,
            state: ThreadState::Idle,
            keep_running: false,
            archive_after: None,
            last_stopped_at: None,
            data_expired_at: None,
            created_at: String::new(),
            updated_at: String::new(),
            repo_project_id: None,
            branch: None,
            base_sha: None,
        };
        ThreadSummary {
            thread,
            activity,
            last_activity_ms: 0,
            turn_started_ms: None,
            last_reply: None,
            last_prompt: None,
            pr: None,
            start_failed: false,
            prompted_ms: None,
            opens: None,
        }
    }

    /// The app's fields, to build a listing from.
    #[derive(Default)]
    struct World {
        summaries: Vec<ThreadSummary>,
        parents: HashMap<String, String>,
        waiting: HashSet<String>,
        held: HashMap<String, Activity>,
        hidden: BTreeSet<String>,
        collapsed: HashSet<String>,
    }

    impl World {
        fn of(rows: &[(&str, Activity)]) -> World {
            World {
                summaries: rows.iter().map(|(id, a)| row(id, *a)).collect(),
                ..Default::default()
            }
        }

        fn handed(mut self, child: &str, parent: &str) -> World {
            self.parents.insert(child.into(), parent.into());
            self
        }

        /// Each thread made in the order given here, whatever order the rows come in.
        fn made_in_order(mut self, order: &[&str]) -> World {
            for s in &mut self.summaries {
                let at = order.iter().position(|id| *id == s.thread.id).unwrap();
                s.thread.created_at = format!("2026-12-11T10:00:{at:02}.000Z");
            }
            self
        }

        fn collapse(mut self, ids: &[&str]) -> World {
            self.collapsed = ids.iter().map(|id| id.to_string()).collect();
            self
        }

        /// Each shown row, top to bottom: its id, drawn at its depth.
        fn tree(&self) -> Vec<String> {
            let l = self.listing();
            GROUPS
                .into_iter()
                .flat_map(|g| {
                    l.group(g)
                        .iter()
                        .map(|r| format!("{}{}", "  ".repeat(r.depth), r.summary.thread.id))
                        .collect::<Vec<_>>()
                })
                .collect()
        }

        fn listing(&self) -> Listing<'_> {
            Listing::build(Inputs {
                summaries: &self.summaries,
                parents: &self.parents,
                waiting: &self.waiting,
                held: &self.held,
                hidden_projects: &self.hidden,
                collapsed_hand_offs: &self.collapsed,
            })
        }

        /// Each group's ids, top to bottom.
        fn shown(&self) -> Vec<(Activity, Vec<String>)> {
            let l = self.listing();
            GROUPS
                .into_iter()
                .map(|g| {
                    (
                        g,
                        l.group(g)
                            .iter()
                            .map(|r| r.summary.thread.id.clone())
                            .collect::<Vec<_>>(),
                    )
                })
                .filter(|(_, ids)| !ids.is_empty())
                .collect()
        }
    }

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn each_activity_has_its_group_and_expired_threads_sit_with_the_archived() {
        let w = World::of(&[
            ("u", Unread),
            ("i", Idle),
            ("w", Working),
            ("a", Archived),
            ("e", Expired),
        ]);
        assert_eq!(
            w.shown(),
            vec![
                (Unread, ids(&["u"])),
                (Idle, ids(&["i"])),
                (Working, ids(&["w"])),
                (Archived, ids(&["a", "e"]))
            ]
        );
        assert_eq!(w.listing().shown_group("e"), Some(Archived));
    }

    #[test]
    fn a_handed_thread_is_nested_under_its_parent_only_while_its_parent_is_there() {
        // The parent there: the child's row right under it, one level in, whatever its own
        // activity: it shows in its parent's group.
        let w = World::of(&[("c", Working), ("p", Idle)]).handed("c", "p");
        assert_eq!(w.shown(), vec![(Idle, ids(&["p", "c"]))]);
        let l = w.listing();
        let (p, c) = (&l.group(Idle)[0], &l.group(Idle)[1]);
        assert_eq!((p.depth, p.hand_offs, p.handed), (0, 1, false));
        assert_eq!((c.depth, c.hand_offs, c.handed), (1, 0, true));
        assert_eq!(c.parent.map(|p| p.thread.id.as_str()), Some("p"));
        assert_eq!(l.row_for("c"), "c");
        assert_eq!(l.shown_group("c"), Some(Idle));
        assert_eq!(l.count(Idle), 2);
        // The parent gone (deleted, forgotten): its own row, marked as handed, with no parent.
        let w = World::of(&[("c", Working)]).handed("c", "p");
        assert_eq!(w.shown(), vec![(Working, ids(&["c"]))]);
        let l = w.listing();
        let c = &l.group(Working)[0];
        assert!(c.handed && c.parent.is_none() && c.depth == 0);
        assert_eq!(l.row_for("c"), "c");
    }

    #[test]
    fn an_archived_handed_thread_is_under_archived_with_its_parent_named() {
        for done in [Archived, Expired] {
            let w = World::of(&[("p", Idle), ("c", done)]).handed("c", "p");
            assert_eq!(
                w.shown(),
                vec![(Idle, ids(&["p"])), (Archived, ids(&["c"]))]
            );
            let l = w.listing();
            let c = &l.group(Archived)[0];
            assert_eq!(c.parent.map(|p| p.thread.id.as_str()), Some("p"));
            assert_eq!(c.depth, 0);
            // Its parent's row doesn't count it.
            assert_eq!(l.group(Idle)[0].hand_offs, 0);
            assert_eq!(l.row_for("c"), "c");
        }
    }

    /// Archiving a thread archives its hand-offs with it; one brought back by itself, under a
    /// thread still archived, has a row of its own (Archived would hide it, folded), naming it.
    #[test]
    fn a_hand_off_of_an_archived_thread_has_a_row_of_its_own() {
        let w = World::of(&[("p", Archived), ("c", Working), ("g", Idle)])
            .handed("c", "p")
            .handed("g", "c");
        assert_eq!(
            w.shown(),
            vec![(Working, ids(&["c", "g"])), (Archived, ids(&["p"]))]
        );
        let l = w.listing();
        let c = &l.group(Working)[0];
        assert_eq!((c.depth, c.handed), (0, true));
        assert_eq!(c.parent.map(|p| p.thread.id.as_str()), Some("p"));
        assert_eq!(l.group(Working)[1].depth, 1);
        assert_eq!(l.group(Archived)[0].hand_offs, 0);
    }

    #[test]
    fn hand_offs_nest_further_in_the_order_they_were_handed() {
        // top handed work to a, then b; a handed work to a1. The rows come newest first.
        let w = World::of(&[
            ("b", Unread),
            ("a1", Working),
            ("a", Idle),
            ("top", Working),
            ("other", Working),
        ])
        .made_in_order(&["other", "top", "a", "a1", "b"])
        .handed("a", "top")
        .handed("b", "top")
        .handed("a1", "a");
        assert_eq!(
            w.tree(),
            ["top", "  a", "    a1", "  b", "other"].map(String::from)
        );
        let l = w.listing();
        let rows = l.group(Working);
        let at = |id: &str| rows.iter().find(|r| r.summary.thread.id == id).unwrap();
        // The guide lines: top's goes on past a and a1 to b; a's ends at a1.
        assert_eq!(at("a").guides, [true]);
        assert_eq!(at("a1").guides, [true, false]);
        assert_eq!(at("b").guides, [false]);
        assert_eq!((at("top").hand_offs, at("a").hand_offs), (2, 1));
        // A thread the sidebar doesn't have: itself.
        assert_eq!(l.row_for("gone"), "gone");
        assert_eq!(l.nested_under("a1"), ["a", "top"]);
        // Working rows are ordered by when their turn started; the nested ones go with theirs.
        let mut w = w;
        for s in &mut w.summaries {
            s.turn_started_ms = match s.thread.id.as_str() {
                "other" => Some(200),
                "top" => Some(100),
                _ => Some(900),
            };
        }
        assert_eq!(
            w.tree(),
            ["other", "top", "  a", "    a1", "  b"].map(String::from)
        );
    }

    #[test]
    fn collapsed_hand_offs_fold_away_and_their_threads_stand_in_the_row_above() {
        let w = World::of(&[("top", Idle), ("a", Idle), ("a1", Unread), ("b", Idle)])
            .made_in_order(&["top", "a", "a1", "b"])
            .handed("a", "top")
            .handed("b", "top")
            .handed("a1", "a");
        // Fold a's: a1 goes, and a's row says one of them is unread.
        let one = w.collapse(&["a"]);
        assert_eq!(one.tree(), ["top", "  a", "  b"].map(String::from));
        let l = one.listing();
        let a = &l.group(Idle)[1];
        assert!(a.collapsed && a.folded_unread && a.hand_offs == 1);
        assert_eq!(l.row_for("a1"), "a");
        // The group still counts every thread it lists.
        assert_eq!(l.count(Idle), 4);
        // Fold top's too: everything under it goes, and it stands for them all.
        let both = one.collapse(&["top", "a"]);
        assert_eq!(both.tree(), ["top"].map(String::from));
        let l = both.listing();
        assert!(l.group(Idle)[0].collapsed && l.group(Idle)[0].folded_unread);
        assert_eq!(
            (l.row_for("a"), l.row_for("a1")),
            ("top".into(), "top".into())
        );
        assert_eq!(l.visible(&HashSet::new()), vec![("top".to_string(), Idle)]);
        // A row with nothing under it isn't folded, whatever was kept.
        let w = World::of(&[("solo", Idle)]).collapse(&["solo"]);
        assert!(!w.listing().group(Idle)[0].collapsed);
    }

    #[test]
    fn hand_offs_that_come_back_round_are_rows_of_their_own() {
        let w = World::of(&[("x", Idle), ("y", Idle), ("z", Idle)])
            .handed("x", "y")
            .handed("y", "x")
            .handed("z", "x");
        assert_eq!(w.tree(), ["x", "  z", "y"].map(String::from));
    }

    #[test]
    fn the_filter_takes_a_row_with_everything_nested_under_it() {
        let mut w = World::of(&[("p", Idle), ("c", Idle), ("q", Idle), ("d", Idle)])
            .made_in_order(&["p", "c", "q", "d"])
            .handed("c", "p")
            .handed("d", "q");
        for s in &mut w.summaries {
            s.thread.repo_project_id = Some(
                match s.thread.id.as_str() {
                    "p" | "d" => "p_shown",
                    _ => "p_hidden",
                }
                .into(),
            );
        }
        w.hidden = ["p_hidden".to_string()].into();
        // c is in a hidden project, but nested under p; d isn't, but q is hidden.
        assert_eq!(w.tree(), ["p", "  c"].map(String::from));
    }

    #[test]
    fn waiting_on_a_hand_off_an_idle_thread_is_still_at_work() {
        let mut w = World::of(&[("p", Idle), ("q", Unread)]);
        w.waiting = ["p".to_string(), "q".to_string()].into();
        // Unread stays unread: it has something to read.
        assert_eq!(
            w.shown(),
            vec![(Unread, ids(&["q"])), (Working, ids(&["p"]))]
        );
    }

    #[test]
    fn held_rows_stay_where_they_were() {
        let mut w = World::of(&[
            ("read", Idle),
            ("done", Idle),
            ("done-unread", Unread),
            ("again", Working),
            ("gone", Archived),
        ]);
        // Opened unread, now read: under Unread. Its turn just ended (read or not): under Working.
        // At work again, or archived: a hold doesn't keep it.
        w.held = [
            ("read", Unread),
            ("done", Working),
            ("done-unread", Working),
            ("again", Unread),
            ("gone", Unread),
        ]
        .into_iter()
        .map(|(id, g)| (id.to_string(), g))
        .collect();
        assert_eq!(
            w.shown(),
            vec![
                (Unread, ids(&["read"])),
                (Working, ids(&["done", "done-unread", "again"])),
                (Archived, ids(&["gone"]))
            ]
        );
    }

    #[test]
    fn working_rows_are_ordered_by_when_their_turn_started_and_the_rest_as_they_came() {
        let mut w = World::of(&[
            ("i1", Idle),
            ("w-old", Working),
            ("i2", Idle),
            ("w-new", Working),
            ("w-none", Working),
        ]);
        for s in &mut w.summaries {
            (s.turn_started_ms, s.last_activity_ms) = match s.thread.id.as_str() {
                "w-old" => (Some(100), 900),
                "w-new" => (Some(300), 300),
                // No turn start (a held row): when it was last active.
                "w-none" => (None, 200),
                "i1" => (None, 10),
                _ => (None, 20),
            };
        }
        assert_eq!(
            w.shown(),
            vec![
                (Idle, ids(&["i1", "i2"])),
                (Working, ids(&["w-new", "w-none", "w-old"]))
            ]
        );
    }

    #[test]
    fn the_filter_hides_projects_and_threads_with_none() {
        let mut w = World::of(&[("a", Idle), ("b", Idle), ("none", Idle)]);
        w.summaries[0].thread.repo_project_id = Some("p_a".into());
        w.summaries[1].thread.repo_project_id = Some("p_b".into());
        w.hidden = ["p_a".to_string()].into();
        assert_eq!(w.shown(), vec![(Idle, ids(&["b", "none"]))]);
        w.hidden = [crate::app::NO_PROJECT.to_string()].into();
        assert_eq!(w.shown(), vec![(Idle, ids(&["a", "b"]))]);
        // Hidden, it still has a group.
        assert_eq!(w.listing().shown_group("none"), Some(Idle));
    }

    #[test]
    fn visible_rows_leave_out_collapsed_groups_in_the_sidebars_order() {
        let w = World::of(&[("a", Archived), ("w", Working), ("i", Idle), ("u", Unread)]);
        let l = w.listing();
        let all = l.visible(&HashSet::new());
        assert_eq!(
            all,
            vec![
                ("u".into(), Unread),
                ("i".into(), Idle),
                ("w".into(), Working),
                ("a".into(), Archived)
            ]
        );
        assert_eq!(
            l.visible(&[Archived, Idle].into()),
            vec![("u".to_string(), Unread), ("w".to_string(), Working)]
        );
        // Nested rows are walked through in place, under their top row's group; folded ones
        // aren't.
        let w = World::of(&[("w", Working), ("i", Idle), ("c", Unread), ("d", Idle)])
            .made_in_order(&["w", "i", "c", "d"])
            .handed("c", "i")
            .handed("d", "c");
        let rows = |w: &World| {
            w.listing()
                .visible(&HashSet::new())
                .into_iter()
                .map(|(id, g)| format!("{id} {g:?}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(rows(&w), ["i Idle", "c Idle", "d Idle", "w Working"]);
        assert_eq!(rows(&w.collapse(&["c"])), ["i Idle", "c Idle", "w Working"]);
    }

    #[test]
    fn rows_from_one_prompt_on_several_models_are_twins() {
        let mut w = World::of(&[
            ("claude", Working),
            ("codex", Idle),
            ("other", Idle),
            ("hidden", Idle),
            ("child", Idle),
            ("p", Idle),
        ])
        .handed("child", "p");
        for s in &mut w.summaries {
            if matches!(s.thread.id.as_str(), "claude" | "codex" | "child") {
                s.thread.title = "Fix the flaky test".into();
            }
            if s.thread.id == "hidden" {
                s.thread.title = "Title other".into();
                s.thread.repo_project_id = Some("p_x".into());
            }
        }
        w.hidden = ["p_x".to_string()].into();
        let l = w.listing();
        let twin = |g: Activity, id: &str| {
            l.group(g)
                .iter()
                .find(|r| r.summary.thread.id == id)
                .map(|r| r.twin)
        };
        // Under different groups, still twins.
        assert_eq!(
            (twin(Working, "claude"), twin(Idle, "codex")),
            (Some(true), Some(true))
        );
        // A nested row is a row of its own: it makes one, and is one.
        assert_eq!(twin(Idle, "child"), Some(true));
        // One the filter hides still counts (its row is there with the filter off).
        assert_eq!(twin(Idle, "other"), Some(true));
    }

    #[test]
    fn every_thread_has_a_group_to_spot_moves_by() {
        let mut w = World::of(&[("p", Idle), ("c", Working), ("x", Unread)]).handed("c", "p");
        w.summaries[2].thread.repo_project_id = Some("p_x".into());
        w.hidden = ["p_x".to_string()].into();
        let groups = w.listing().groups();
        assert_eq!(groups.len(), 3);
        // c shows in p's group, nested under it.
        assert_eq!(
            (groups["p"], groups["c"], groups["x"]),
            (Idle, Idle, Unread)
        );
    }
}
