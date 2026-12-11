import XCTest

/// The threads a thread handed work to, nested under it on Threads, and the question before
/// archiving one while they're at work, against `flotilla serve --offline` on
/// `ios/script/hand-offs.py`'s database. `test90Pair` pairs from `$FLOTILLA_LINK` first;
/// screenshots go to `$FLOTILLA_SHOTS`.
final class HandOffsUITests: FlotillaUITestCase {
    static let top = "fc759ff4-7108-4936-abc3-c4bbe2bc20e4"
    static let unread = "936bcd7f-18d0-49bb-9c84-3e7afda2a761"
    static let middle = "a866986f-1097-4727-8a2b-63218953dc43"
    static let working = "9f92ac5b-2122-4b44-8659-0d9c04687380"
    static let deep = "1aa7e161-203c-41a6-8b2f-3cfd0b4850f1"
    static let other = "99422fe0-da4d-4f86-a77d-f76f7bc32202"

    func row(_ id: String) -> XCUIElement { any("thread-\(id)") }

    func gone(_ id: String) {
        XCTAssertTrue(row(id).waitForNonExistence(timeout: 10), "row \(id) goes")
    }

    func test90Pair() throws {
        try startPairing()
        app.buttons["pairConnect"].tap()
        waitForList()
        allowNotifications(timeout: 5)
        waitForThreads(Self.top)
    }

    /// The list as it is, for screenshots.
    func test91Shoot() {
        launchToThreads(Self.top)
        sleep(2)
        shot("hand-offs")
    }

    func test92NestedAndFolded() {
        launchToThreads(Self.top)
        let nested = [Self.unread, Self.working, Self.deep, Self.middle].map { row($0) }
        for r in nested { XCTAssertTrue(r.waitForExistence(timeout: 10)) }
        XCTAssertTrue(row(Self.middle).label.contains("handed off by Slugify function with second-opinion reviews"), row(Self.middle).label)
        XCTAssertLessThan(row(Self.top).frame.minX, row(Self.middle).frame.minX, "nested further in")
        sleep(1)
        shot("hand-offs-1-nested")

        let fold = app.buttons["fold-\(Self.middle)"]
        fold.tap()
        gone(Self.working)
        gone(Self.deep)
        XCTAssertTrue(row(Self.middle).exists && fold.value as? String == "Folded", "folded, and the thread isn't opened")
        app.buttons["fold-\(Self.top)"].tap()
        gone(Self.middle)
        XCTAssertEqual(app.buttons["fold-\(Self.top)"].label, "2 hand-offs, unread")
        sleep(1)
        shot("hand-offs-2-folded")

        app.terminate()
        launchToThreads(Self.top)
        XCTAssertFalse(row(Self.middle).waitForExistence(timeout: 3), "still folded")
        app.buttons["fold-\(Self.top)"].tap()
        XCTAssertTrue(row(Self.middle).waitForExistence(timeout: 5))
        XCTAssertFalse(row(Self.working).exists, "still folded under its own")
        app.buttons["fold-\(Self.middle)"].tap()
        XCTAssertTrue(row(Self.working).waitForExistence(timeout: 5))
        row(Self.working).tap()
        XCTAssertTrue(any("composer").waitForExistence(timeout: 10), "a nested row opens its thread")
        app.navigationBars.buttons.firstMatch.tap()
        waitForThreads(Self.middle)
        row(Self.middle).coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0.5)).withOffset(CGVector(dx: -12, dy: 0)).tap()
        XCTAssertTrue(any("composer").waitForExistence(timeout: 10), "one with hand-offs opens from its edge")
    }

    func test93ArchiveAsksFirst() {
        launchToThreads(Self.top)
        let ask = app.alerts["Archive “Slugify function with second-opinion reviews” and its hand-off?"]

        row(Self.top).swipeLeft()
        app.buttons["Archive"].firstMatch.tap()
        XCTAssertTrue(ask.waitForExistence(timeout: 5), "a swipe asks")
        XCTAssertTrue(ask.staticTexts["A thread it handed work to is still working. Archiving it stops that thread too; Unarchive brings them both back."].exists)
        sleep(1)
        shot("hand-offs-3-archive-asks")
        ask.buttons["Cancel"].tap()
        XCTAssertFalse(app.buttons["undoArchive"].waitForExistence(timeout: 2), "nothing archived")
        XCTAssertTrue(row(Self.top).exists && row(Self.working).exists)

        row(Self.top).press(forDuration: 1)
        app.buttons["Archive"].firstMatch.tap()
        XCTAssertTrue(ask.waitForExistence(timeout: 5), "the menu asks")
        ask.buttons["Cancel"].tap()

        row(Self.top).tap()
        XCTAssertTrue(app.buttons["threadMenu"].waitForExistence(timeout: 10))
        app.buttons["threadMenu"].tap()
        app.buttons["Archive"].firstMatch.tap()
        XCTAssertTrue(ask.waitForExistence(timeout: 5), "the thread's menu asks")
        ask.buttons["archiveConfirm"].firstMatch.tap()
        XCTAssertTrue(app.navigationBars["Threads"].waitForExistence(timeout: 5), "back to the list")
        let undo = app.buttons["undoArchive"]
        XCTAssertTrue(undo.waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Archived, 5 threads"].waitForExistence(timeout: 3), "its hand-offs go with it")
        undo.tap()
        for id in [Self.top, Self.middle, Self.working, Self.deep, Self.unread] {
            XCTAssertTrue(row(id).waitForExistence(timeout: 10), "row \(id) is back")
        }
    }

    func test94ArchivesAtOnceWithNoneAtWork() {
        launchToThreads(Self.other)
        row(Self.other).swipeLeft()
        app.buttons["Archive"].firstMatch.tap()
        let undo = app.buttons["undoArchive"]
        XCTAssertTrue(undo.waitForExistence(timeout: 5), "archived without asking")
        undo.tap()
        XCTAssertTrue(row(Self.other).waitForExistence(timeout: 10))
    }

    /// The unread thread counts on the app's icon though it's nested, and stops once it's read.
    func test95Badge() {
        let icon = springboard.icons["Flotilla"]
        func badge(_ value: String) {
            XCUIDevice.shared.press(.home)
            let shows = NSPredicate(format: "value CONTAINS %@", value)
            let clear = NSPredicate(format: "value == nil OR value == ''")
            expectation(for: value.isEmpty ? clear : shows, evaluatedWith: icon)
            waitForExpectations(timeout: 10)
        }
        func mark(_ command: String) {
            app.activate()
            waitForThreads(Self.unread)
            sleep(2)
            row(Self.unread).press(forDuration: 1.5)
            XCTAssertTrue(app.buttons[command].waitForExistence(timeout: 5), command)
            app.buttons[command].tap()
        }
        launchToThreads(Self.top)
        sleep(2)
        badge("1")
        shot("hand-offs-4-badge")
        mark("Mark as read")
        sleep(2)
        badge("")
        mark("Mark as unread")
        sleep(2)
        badge("1")
    }
}
