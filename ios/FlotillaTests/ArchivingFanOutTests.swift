import FlotillaKit
import Foundation
import Testing
@testable import Flotilla

@MainActor
@Suite struct ArchivingNotice {
    @Test func `the notice says what was archived, and a merge that did it`() {
        let now = Date()
        #expect(ArchiveNotice(ids: ["t1"], at: now).text == "Archived 1 thread")
        #expect(ArchiveNotice(ids: ["t1", "t2"], at: now).text == "Archived 2 threads")
        #expect(ArchiveNotice(ids: ["t1"], merged: ["t1": 12], at: now).text == "#12 merged · Archived")
        #expect(ArchiveNotice(ids: ["t1", "t2"], merged: ["t1": 12], at: now).text == "Archived 2 threads")
        #expect(ArchiveNotice(ids: ["t2"], merged: ["t1": 12], at: now).text == "Archived 1 thread")
    }

    @Test func `archiving asks in the Mac's words`() {
        let one = ThreadAsk.archiving("Fix login", atWork: 1)
        #expect(one.title == "Archive “Fix login” and its hand-off?")
        #expect(one.message == "A thread it handed work to is still working. Archiving it stops that thread too; Unarchive brings them both back.")
        let two = ThreadAsk.archiving("Fix login", atWork: 2)
        #expect(two.title == "Archive “Fix login” and its hand-offs?")
        #expect(two.message == "2 threads it handed work to are still working. Archiving it stops them too; Unarchive brings them all back.")
    }

    @Test func `what's folded is kept for its server`() {
        let server = PairedServer(url: "http://127.0.0.1:7791", id: "srv_folds", client: "d1")
        let other = PairedServer(url: "http://127.0.0.1:7792", id: "srv_other", client: "d1")
        defer { UserDefaults.standard.removeObject(forKey: "foldedHandOffs.srv_folds") }
        let model = AppModel(server: server, token: nil)
        model.toggleHandOffs("t1")
        model.toggleHandOffs("t2")
        model.toggleHandOffs("t1")
        #expect(model.foldedHandOffs == ["t2"])
        #expect(AppModel(server: server, token: nil).foldedHandOffs == ["t2"])
        #expect(AppModel(server: other, token: nil).foldedHandOffs.isEmpty)
    }

    @Test func `a starting thread's model, as a row says it`() {
        #expect(Format.model(provider: "claude-code", model: "opus", effort: "high", fast: true, catalog: nil) == "Opus · high · fast")
        #expect(Format.model(provider: "codex", model: "gpt", effort: "none", fast: false, catalog: nil) == "GPT")
        #expect(Format.model(provider: "claude-code", model: "claude-sonnet-5", effort: nil, fast: false, catalog: nil) == "Sonnet 5")
    }
}
