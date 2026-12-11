/// A row Threads lists.
public struct Listed: Sendable, Hashable, Identifiable {
    public var summary: ThreadSummary
    /// How far it's nested: 0 for a top row, 1 under the thread that handed it work, 2 under
    /// the one that handed that one work, and so on.
    public var depth: Int
    /// The guide lines beside a nested row, one for each level above it (`depth` of them), the
    /// last the one it branches from: whether that level's line goes on below this row (a row
    /// further down hangs from it).
    public var guides: [Bool]
    /// How many threads it handed work to: the rows nested right under it.
    public var handOffs: Int
    /// Those rows are folded away.
    public var folded: Bool
    /// Folded away, one of them (or one nested deeper) is unread.
    public var foldedUnread: Bool

    public var id: String { summary.id }

    public init(_ summary: ThreadSummary, guides: [Bool] = [], handOffs: Int = 0, folded: Bool = false) {
        self.summary = summary
        depth = guides.count
        self.guides = guides
        self.handOffs = handOffs
        self.folded = folded
        foldedUnread = false
    }

    /// Its hand-offs' rows come right under it.
    public var unfolds: Bool { handOffs > 0 && !folded }
}

/// Which threads Threads lists, under which group and in which order, with `listing.rs`'s
/// rules: a thread another handed work to is listed under that one, indented, as a tree, in the
/// group the top row shows in, whatever its own activity, and folds away with it.
public struct Listing: Sendable {
    /// One group: its rows, and how many threads it has with those folded away.
    public struct Group: Sendable {
        public var rows: [Listed] = []
        public var count = 0
    }

    public private(set) var unread = Group()
    public private(set) var working = Group()
    public private(set) var idle = Group()
    public private(set) var archived = Group()

    public var isEmpty: Bool { unread.rows.isEmpty && working.rows.isEmpty && idle.rows.isEmpty && archived.rows.isEmpty }

    /// `hiding`: threads being deleted. `folded`: threads whose hand-offs are folded away.
    public init(_ sidebar: Sidebar?, hiding: Set<String> = [], folded: Set<String> = []) {
        guard let sidebar else { return }
        let threads = sidebar.threads.filter { !hiding.contains($0.id) }
        let nested = Self.nesting(threads, parents: sidebar.parents)
        let waiting = Set(sidebar.waiting)
        var handOffs: [String: [ThreadSummary]] = [:]
        var tops: [ThreadSummary] = []
        for row in threads {
            if let parent = nested[row.id] { handOffs[parent, default: []].append(row) } else { tops.append(row) }
        }
        for id in handOffs.keys {
            handOffs[id]?.sort { ($0.thread.createdAt, $0.id) < ($1.thread.createdAt, $1.id) }
        }
        let tree = Tree(handOffs: handOffs, folded: folded)
        var atWork: [ThreadSummary] = []
        for row in tops {
            switch row.activity {
            case .unread: tree.add(row, to: &unread)
            case .working: atWork.append(row)
            case .idle where waiting.contains(row.id): atWork.append(row)
            case .idle: tree.add(row, to: &idle)
            case .archived, .expired: tree.add(row, to: &archived)
            }
        }
        atWork.sort { ($0.turnStartedMs ?? $0.lastActivityMs) > ($1.turnStartedMs ?? $1.lastActivityMs) }
        for row in atWork { tree.add(row, to: &working) }
    }

    /// Where each thread another handed work to is listed: under that one while it's there. One
    /// archived or expired is under Archived on its own, and one under an archived thread
    /// (brought back by itself) has a row of its own: Archived starts folded, and would hide it.
    /// So has one whose hand-offs come back round to itself, which would hide them all.
    private static func nesting(_ threads: [ThreadSummary], parents: [String: String]) -> [String: String] {
        let live = Set(threads.filter { $0.activity != .archived && $0.activity != .expired }.map(\.id))
        let nested = parents.filter { live.contains($0.key) && live.contains($0.value) }
        return nested.filter { child, _ in
            var at = child
            for _ in 0..<nested.count {
                guard let up = nested[at] else { return true }
                if up == child { return false }
                at = up
            }
            return true
        }
    }

    private struct Tree {
        let handOffs: [String: [ThreadSummary]]
        let folded: Set<String>

        /// `row`, then the rows nested under it, unless they're folded away (`hidden`: it is
        /// too). Whether any of them is unread.
        @discardableResult
        func add(_ row: ThreadSummary, to group: inout Group, guides: [Bool] = [], hidden: Bool = false) -> Bool {
            let under = handOffs[row.id] ?? []
            let folds = !under.isEmpty && folded.contains(row.id)
            let at = group.rows.count
            group.count += 1
            if !hidden {
                group.rows.append(Listed(row, guides: guides, handOffs: under.count, folded: folds))
            }
            var unread = false
            for (n, child) in under.enumerated() {
                if add(child, to: &group, guides: guides + [n + 1 < under.count], hidden: hidden || folds) { unread = true }
            }
            if !hidden, folds { group.rows[at].foldedUnread = unread }
            return unread || row.activity == .unread
        }
    }
}

extension Sidebar {
    /// The threads `id` handed work to, the ones they handed work to, and so on: what's archived
    /// with it (as `flotilla_core::orchestrate::hand_offs_under`).
    public func handOffs(under id: String) -> Set<String> {
        var out: Set<String> = []
        var from = [id]
        while let at = from.popLast() {
            for (child, parent) in parents where parent == at && child != id && out.insert(child).inserted {
                from.append(child)
            }
        }
        return out
    }

    /// How many of them are at work (a turn running, or waiting on a hand-off of their own):
    /// archiving `id` stops them.
    public func handOffsAtWork(under id: String) -> Int {
        let under = handOffs(under: id)
        let waiting = Set(waiting)
        return threads.count { under.contains($0.id) && ($0.activity == .working || ($0.activity == .idle && waiting.contains($0.id))) }
    }

    /// The count on the app's icon, as the Mac's (`notify::unread`): the threads marked unread,
    /// nested or not.
    public var unread: Int { threads.count { $0.activity == .unread } }
}
