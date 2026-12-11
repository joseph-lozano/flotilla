import Foundation
import Testing
@testable import FlotillaKit

/// Threads' groups and the tree of hand-offs in them, as `listing.rs`'s tests have them.
@Suite struct ListingTests {
    /// A sidebar of `rows` (id and activity, newest first), each made in the order of its id.
    static func sidebar(_ rows: [(String, Activity)], handed: [String: String] = [:], waiting: [String] = []) -> Sidebar {
        let threads: [JSON] = rows.map { id, activity in
            ["thread": ["id": .string(id), "title": .string("Title \(id)"), "state": "idle", "created_at": .string(id)], "activity": .string(activity.rawValue)]
        }
        let data: JSON = ["threads": .array(threads), "parents": .object(handed.mapValues { .string($0) }), "waiting": .array(waiting.map { .string($0) })]
        return try! Sidebar(json: data)
    }

    /// A group's rows, each its id drawn at its depth.
    static func tree(_ g: Listing.Group) -> [String] {
        g.rows.map { String(repeating: "  ", count: $0.depth) + $0.id }
    }

    @Test func `each activity has its group, and expired threads sit with the archived`() {
        let l = Listing(Self.sidebar([("u", .unread), ("i", .idle), ("w", .working), ("a", .archived), ("e", .expired), ("q", .idle)], waiting: ["q"]))
        #expect(Self.tree(l.unread) == ["u"])
        #expect(Self.tree(l.idle) == ["i"])
        #expect(Self.tree(l.working) == ["w", "q"], "one waiting on a hand-off is at work")
        #expect(Self.tree(l.archived) == ["a", "e"])
        #expect(!l.isEmpty && Listing(nil).isEmpty)
    }

    @Test func `a hand-off is nested in the group of the thread that handed it work`() {
        let l = Listing(Self.sidebar([("c", .working), ("p", .idle)], handed: ["c": "p"]))
        #expect(Self.tree(l.idle) == ["p", "  c"])
        #expect(l.working.rows.isEmpty && l.idle.count == 2)
        #expect(l.idle.rows.map(\.handOffs) == [1, 0])
        let alone = Listing(Self.sidebar([("c", .working)], handed: ["c": "p"]))
        #expect(Self.tree(alone.working) == ["c"], "its parent isn't there")
    }

    @Test func `being deleted, a thread's hand-offs have rows of their own`() {
        let s = Self.sidebar([("p", .idle), ("c", .idle)], handed: ["c": "p"])
        #expect(Self.tree(Listing(s, hiding: ["p"]).idle) == ["c"])
        #expect(Self.tree(Listing(s, hiding: ["c"]).idle) == ["p"])
    }

    @Test func `an archived hand-off is under Archived, and one under an archived thread has its own row`() {
        for done in [Activity.archived, .expired] {
            let child = Listing(Self.sidebar([("p", .idle), ("c", done)], handed: ["c": "p"]))
            #expect(Self.tree(child.idle) == ["p"] && Self.tree(child.archived) == ["c"])
            #expect(child.idle.rows[0].handOffs == 0)
            let parent = Listing(Self.sidebar([("p", done), ("c", .unread)], handed: ["c": "p"]))
            #expect(Self.tree(parent.archived) == ["p"] && Self.tree(parent.unread) == ["c"])
        }
    }

    @Test func `hand-offs nest further, in the order they were handed the work, with their guide lines`() {
        let handed = ["c1": "p", "c2": "p", "d1": "c1", "d2": "c1"]
        let l = Listing(Self.sidebar([("d2", .idle), ("x", .idle), ("c2", .idle), ("d1", .idle), ("c1", .idle), ("p", .idle)], handed: handed))
        #expect(Self.tree(l.idle) == ["x", "p", "  c1", "    d1", "    d2", "  c2"])
        #expect(l.idle.rows.map(\.guides) == [[], [], [true], [true, true], [true, false], [false]])
        #expect(l.idle.rows.map(\.unfolds) == [false, true, true, false, false, false])
    }

    @Test func `folded away, hand-offs still count, and say one is unread`() {
        let handed = ["c": "p", "d": "c"]
        let s = Self.sidebar([("p", .idle), ("c", .idle), ("d", .unread)], handed: handed)
        let top = Listing(s, folded: ["p"])
        #expect(Self.tree(top.idle) == ["p"] && top.idle.count == 3)
        #expect(top.idle.rows[0].folded && top.idle.rows[0].foldedUnread && top.idle.rows[0].handOffs == 1)
        let inner = Listing(s, folded: ["c"])
        #expect(Self.tree(inner.idle) == ["p", "  c"])
        #expect(inner.idle.rows.map(\.foldedUnread) == [false, true])
        let read = Listing(Self.sidebar([("p", .unread), ("c", .idle)], handed: ["c": "p"]), folded: ["p"])
        #expect(!read.unread.rows[0].foldedUnread, "its own mark isn't one folded under it")
        #expect(!Listing(s, folded: ["d"]).idle.rows[2].folded, "nothing under it to fold")
    }

    @Test func `hand-offs that come back round each have a row`() {
        let l = Listing(Self.sidebar([("a", .idle), ("b", .idle), ("c", .idle), ("s", .idle)], handed: ["a": "b", "b": "a", "c": "a", "s": "s"]))
        #expect(Self.tree(l.idle) == ["a", "  c", "b", "s"])
    }

    @Test func `archiving asks about the hand-offs under a thread that are at work, however deep`() {
        let handed = ["c": "p", "d": "c", "e": "c", "x": "q"]
        let s = Self.sidebar([("p", .idle), ("c", .idle), ("d", .working), ("e", .unread), ("q", .idle), ("x", .idle)], handed: handed, waiting: ["c"])
        #expect(s.handOffs(under: "p") == ["c", "d", "e"])
        #expect(s.handOffsAtWork(under: "p") == 2, "c waits on d, which works")
        #expect(s.handOffsAtWork(under: "c") == 1)
        #expect(s.handOffsAtWork(under: "d") == 0, "itself isn't one")
        #expect(s.handOffsAtWork(under: "q") == 0)
        let loop = Self.sidebar([("a", .working), ("b", .working)], handed: ["a": "b", "b": "a"])
        #expect(loop.handOffs(under: "a") == ["b"] && loop.handOffsAtWork(under: "a") == 1)
    }

    @Test func `the badge counts every unread thread, nested or folded away or not`() {
        let s = Self.sidebar([("p", .idle), ("c", .unread), ("u", .unread), ("w", .working), ("a", .archived)], handed: ["c": "p"])
        let l = Listing(s)
        let marked = (l.unread.rows + l.working.rows + l.idle.rows + l.archived.rows).count { $0.summary.activity == .unread }
        #expect(s.unread == 2 && marked == 2)
    }
}
