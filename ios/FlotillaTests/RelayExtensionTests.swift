import FlotillaKit
import Foundation
import Testing
import UserNotifications

/// The Notification Service Extension's own code (FlotillaNotify), on what the push relay
/// delivers: a ciphertext the server sealed (`relay/test/vectors.json`, which the Rust and Kit
/// tests check too) opens with the key in the shared Keychain group into the server's words and
/// a tap's `flotilla` fields; one it can't open stays the neutral alert. The simulator never
/// runs the extension for `simctl push` (RelayPushUITests covers real delivery).
extension RelayKeychainUsers {
@MainActor
@Suite struct RelayExtension {
    struct Vectors: Decodable {
        struct Seal: Decodable {
            let plaintext: String
            let ciphertext: String
        }

        let key: String
        let other_key: String
        let seals: [Seal]
    }

    static let vectors: Vectors = {
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        return try! JSONDecoder().decode(Vectors.self, from: Data(contentsOf: root.appending(path: "relay/test/vectors.json")))
    }()

    /// What a delivered notification shows, and what a tap reads.
    struct Shown: Sendable {
        let title: String
        let body: String
        let threadIdentifier: String
        let flotilla: [String: String]?
        let sealed: Bool
        let badge: Int?

        init(_ c: UNNotificationContent) {
            title = c.title
            body = c.body
            threadIdentifier = c.threadIdentifier
            flotilla = c.userInfo["flotilla"] as? [String: String]
            sealed = c.userInfo["e"] != nil
            badge = c.badge?.intValue
        }
    }

    /// What the extension delivers for a relay notification carrying `sealed`, with `key` as
    /// this phone's (the Keychain's state put back after).
    func deliver(_ sealed: String, key: String?) async -> Shown {
        let group = NotificationService.group
        let before = RelayKeychain.load(group: group).state ?? RelayState()
        defer { RelayKeychain.save(before, group: group) }
        let current = key.map { RelayRegistration(relay: "https://push.useflotilla.com", server: "srv_3f5c1a7e92d4", handle: "giLjuhbbFalUBROEtNqwBg", secret: "s", key: $0, token: "t", env: "sandbox") }
        #expect(RelayKeychain.save(RelayState(current: current), group: group), "the shared Keychain group keeps it")
        let content = UNMutableNotificationContent()
        content.title = "Flotilla"
        content.body = "New activity"
        content.userInfo = ["aps": ["alert": ["title": "Flotilla", "body": "New activity"], "mutable-content": 1], "e": sealed]
        let request = UNNotificationRequest(identifier: "relay", content: content, trigger: nil)
        return await withCheckedContinuation { done in
            NotificationService().didReceive(request) { done.resume(returning: Shown($0)) }
        }
    }

    @Test func `the shared group is the team's, whichever team builds it`() throws {
        let group = try #require(NotificationService.group)
        let (team, rest) = (group.prefix(10), group.dropFirst(10))
        #expect(team.allSatisfy { $0.isUppercase || $0.isNumber })
        #expect(rest == ".com.useflotilla.flotilla.shared")
    }

    /// The vectors' first note, sealed `age` seconds ago with the vectors' key, with `badge`
    /// (none: from an older server).
    func note(sealed age: TimeInterval, badge: Int? = nil) -> String {
        let v = Self.vectors
        let at = Int64(Date().timeIntervalSince1970 - age)
        var plaintext = v.seals[0].plaintext.replacingOccurrences(of: #""sent_at":1793664000"#, with: #""sent_at":\#(at)"#)
        #expect(plaintext != v.seals[0].plaintext)
        if let badge { plaintext = plaintext.replacingOccurrences(of: #"{"aps":{"#, with: #"{"aps":{"badge":\#(badge),"#) }
        return PushSeal.seal(Data(plaintext.utf8), key: v.key)!
    }

    @Test func `a relayed notification opens into its server's words`() async {
        let v = Self.vectors
        let shown = await deliver(note(sealed: 60), key: v.key)
        #expect(shown.title == "Fix flaky retry test")
        #expect(shown.body == "Finished. PR #42 is open and its 12 checks pass.")
        #expect(shown.threadIdentifier == "t1")
        #expect(!shown.sealed)
        #expect(shown.flotilla == ["server": "srv_3f5c1a7e92d4", "kind": "turn_finished", "thread": "t1"])
        #expect(shown.badge == nil, "an older server's leaves the badge as it was")
    }

    @Test func `a relayed notification puts its server's count on the icon`() async {
        let shown = await deliver(note(sealed: 60, badge: 3), key: Self.vectors.key)
        #expect(shown.badge == 3 && shown.title == "Fix flaky retry test")
    }

    @Test func `one it can't open stays the neutral alert`() async {
        let v = Self.vectors
        for key in [v.other_key, nil] as [String?] {
            let shown = await deliver(note(sealed: 60, badge: 3), key: key)
            #expect(shown.title == "Flotilla" && shown.body == "New activity")
            #expect(shown.flotilla == nil && shown.sealed && shown.badge == nil)
        }
        let replayed = await deliver(note(sealed: PushNote.maxAge + 60, badge: 3), key: v.key)
        #expect(replayed.title == "Flotilla" && replayed.body == "New activity" && replayed.flotilla == nil && replayed.badge == nil)
        let garbled = await deliver("not a ciphertext", key: v.key)
        #expect(garbled.title == "Flotilla" && garbled.body == "New activity")
    }
}
}
