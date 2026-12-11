import FlotillaKit
import SwiftUI

/// A thread's commands, as the Mac's right-click menu and ⋯ have them (`thread_menu.rs`): mark
/// read or unread, archive or unarchive, rename, its pull request, delete. A thread whose VM
/// has expired only opens its pull request and deletes.
struct ThreadMenuItems: View {
    @Environment(AppModel.self) private var model
    let summary: ThreadSummary
    let ask: (ThreadAsk) -> Void

    var body: some View {
        let id = summary.id
        if summary.thread.state != .expired {
            Section {
                if summary.activity == .unread {
                    Button("Mark as read", systemImage: "envelope.open") { model.markRead(id) }
                } else {
                    Button("Mark as unread", systemImage: "envelope.badge") { model.markUnread(id) }
                }
                if summary.activity == .archived {
                    Button("Unarchive", systemImage: "tray.and.arrow.up") { model.archive(id, false) }
                } else {
                    Button("Archive", systemImage: "archivebox") { model.archive(summary, asking: ask) }
                }
                Button("Rename…", systemImage: "pencil") { ask(.rename(summary)) }
            }
        }
        if let url = summary.pr?.url, let link = URL(string: url) {
            Section {
                Link(destination: link) { Label("Open the pull request", systemImage: "arrow.up.right.square") }
            }
        }
        Section {
            Button("Delete…", systemImage: "trash", role: .destructive) { ask(.delete(summary)) }
        }
    }
}

/// What a thread's menu asks before it acts: a new title, or whether to delete it, or to archive
/// it while threads it handed work to are at work (`atWork` of them), which stops them.
enum ThreadAsk: Identifiable {
    case rename(ThreadSummary)
    case delete(ThreadSummary)
    case archive(ThreadSummary, atWork: Int)

    var id: String {
        switch self {
        case .rename(let s): "rename-\(s.id)"
        case .delete(let s): "delete-\(s.id)"
        case .archive(let s, _): "archive-\(s.id)"
        }
    }

    /// Archive's question, in the Mac's words.
    static func archiving(_ title: String, atWork: Int) -> (title: String, message: String) {
        atWork == 1
            ? ("Archive “\(title)” and its hand-off?", "A thread it handed work to is still working. Archiving it stops that thread too; Unarchive brings them both back.")
            : ("Archive “\(title)” and its hand-offs?", "\(atWork) threads it handed work to are still working. Archiving it stops them too; Unarchive brings them all back.")
    }
}

extension AppModel {
    /// Archive a thread: at once, or with a thread it handed work to still at work, once asked.
    func archive(_ s: ThreadSummary, asking ask: (ThreadAsk) -> Void) {
        let atWork = sidebar?.handOffsAtWork(under: s.id) ?? 0
        if atWork > 0 { ask(.archive(s, atWork: atWork)) } else { archive(s.id, true) }
    }
}

extension View {
    /// Rename's field, and Delete's and Archive's questions, for the thread a menu or a swipe
    /// picked.
    func threadAsks(_ asking: Binding<ThreadAsk?>) -> some View {
        modifier(ThreadAsks(asking: asking))
    }
}

private struct ThreadAsks: ViewModifier {
    @Environment(AppModel.self) private var model
    @Binding var asking: ThreadAsk?
    @State private var title = ""

    private var renaming: ThreadSummary? {
        if case .rename(let s) = asking { return s }
        return nil
    }

    private var deleting: ThreadSummary? {
        if case .delete(let s) = asking { return s }
        return nil
    }

    private var archiving: (thread: ThreadSummary, atWork: Int)? {
        if case .archive(let s, let n) = asking { return (s, n) }
        return nil
    }

    func body(content: Content) -> some View {
        let archive = archiving.map { ThreadAsk.archiving(named($0.thread), atWork: $0.atWork) }
        content
            .onChange(of: renaming?.id) { _, id in
                if let id { title = model.title(id, renaming?.thread.title) ?? "" }
            }
            .alert("Rename thread", isPresented: shown(renaming != nil), presenting: renaming) { s in
                TextField("Title", text: $title)
                    .accessibilityIdentifier("renameField")
                Button("Cancel", role: .cancel) {}
                Button("Rename") { model.rename(s.id, to: title) }
                    .disabled(title.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    .accessibilityIdentifier("renameSave")
            }
            .alert(deleteTitle, isPresented: shown(deleting != nil), presenting: deleting) { s in
                Button("Cancel", role: .cancel) {}
                Button("Delete", role: .destructive) { model.delete(s.id) }
                    .accessibilityIdentifier("deleteConfirm")
            } message: { _ in
                Text("Deletes its VM and its history. This can't be undone.")
            }
            .alert(archive?.title ?? "", isPresented: shown(archive != nil), presenting: archiving?.thread) { s in
                Button("Cancel", role: .cancel) {}
                Button("Archive") { model.archive(s.id, true) }
                    .accessibilityIdentifier("archiveConfirm")
            } message: { _ in
                Text(archive?.message ?? "")
            }
    }

    private func named(_ s: ThreadSummary) -> String {
        model.title(s.id, s.thread.title)?.nilIfBlank ?? "New thread"
    }

    private var deleteTitle: String {
        guard let s = deleting else { return "" }
        return "Delete “\(named(s))”?"
    }

    private func shown(_ on: Bool) -> Binding<Bool> {
        Binding(get: { on }, set: { if !$0 { asking = nil } })
    }
}
