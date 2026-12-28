// A KDE Plasma widget for one sticky note.
//
// QML can't write files, so every read and save runs the `stickier-notes` program
// (`stickier-notes widget …`, see src/widget.rs). That keeps one crash-safe save for the app and
// the widget: the note is written to a temporary file and renamed over the old one, never
// overwritten in place. Removing the widget leaves the note's file where it is.
//
// The text box holds rich text. The note travels to and from the program as styled pieces
// (richtext.js), and the program keeps the file as Markdown, the same as the app.

import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import Qt.labs.folderlistmodel
import org.kde.plasma.plasmoid
import org.kde.plasma.core as PlasmaCore
import org.kde.plasma.plasma5support as P5Support
import org.kde.kirigami as Kirigami
import "richtext.js" as RT

PlasmoidItem {
    id: root

    // Same look and choices as the app (src/toolbar.rs).
    readonly property color defaultNoteColor: "#fff39e"
    readonly property color textColor: "#202020"
    readonly property string noteColorHex: RT.wireColor(text)
    readonly property color noteColor: noteColorHex !== "" ? noteColorHex : defaultNoteColor
    readonly property var lines: ["underline", "strike"]
    readonly property var sizes: [13, 0, 20, 26]
    readonly property var textColors: ["", "#c62828", "#e65100", "#2e7d32", "#1565c0", "#6a1b9a", "#757575"]
    readonly property var highlights: ["", "#ffd54f", "#b9f6ca", "#ffb3d9", "#b3e5fc", "#e1bee7"]
    readonly property var noteColors: ["", "#ffd6e7", "#ffe0b2", "#d4f5c9", "#d3ecff", "#e8dcff", "#eeeeee", "#ffffff"]
    // Linux caps one shell argument at 128 KiB, so longer notes are sent in parts.
    readonly property int partSize: 100000

    property string text: ""        // the note now: its colour and styled text (richtext.js)
    property string savedText: ""   // what its file says, in the same form
    property string fingerprint: "" // what the file held when last read or written
    property bool loaded: false     // never save before the file was read: that would wipe it
    property bool loadFailed: false
    property bool saving: false
    property string error: ""
    property string notice: ""      // not an error, such as a conflict copy; click to dismiss
    property bool deleted: false    // the note was deleted on the board and can be put back
    property bool replacing: false  // true while text from the file replaces what's shown
    // Typed into the box but not yet copied into `text`. Reading the whole box is only done
    // when a save is due, not on every key, so a long note stays quick to type in.
    property bool boxEdited: false
    property var flushBox: null     // copies the box into `text`; set by the box
    property int editCount: 0
    property int readCount: 0      // numbers each read, so only the newest reply is used
    property string seenPath: ""   // the file last seen in its folder, and its time and size
    property string seenStamp: ""
    property bool changedMeanwhile: false // it changed while there was text to save
    signal replacedFromDisk()
    // A function, not a bound property: a binding can still hold its old value inside a
    // change handler that runs before it updates, which once skipped the save after a key.
    function isDirty() {
        return loaded && (boxEdited || text !== savedText)
    }

    // Every command carries this widget's id and a random token: Plasma merges identical
    // commands, so two widgets must never send the same string.
    readonly property string token: Plasmoid.id + "-" + Math.random().toString(36).slice(2)
    property int commandCount: 0
    property var pending: ({})

    Plasmoid.backgroundHints: PlasmaCore.Types.ShadowBackground
    switchWidth: Kirigami.Units.gridUnit * 5
    switchHeight: Kirigami.Units.gridUnit * 5

    onTextChanged: {
        if (replacing)
            return
        editCount += 1
        if (isDirty())
            saveSoon.restart()
    }
    Component.onCompleted: start()

    function quote(s) {
        return "'" + s.replace(/'/g, "'\\''") + "'"
    }

    function setNoteColor(color) {
        if (loaded)
            text = RT.withColor(text, color)
    }

    function run(args, done) {
        commandCount += 1
        // ~/.local/bin is where install.sh puts the program, in case it isn't on Plasma's PATH.
        const source = 'PATH="$PATH:$HOME/.local/bin:$HOME/.cargo/bin" stickier-notes widget '
            + args + " #" + token + "-" + commandCount
        pending[source] = done
        exec.connectSource(source)
    }

    function failure(code, stderr, what) {
        if (code === 127)
            return "The stickier-notes program isn't installed. Install it from github.com/issamarida/stickier-notes/releases."
        return what + ": " + (stderr.trim() || "error " + code)
    }

    function start() {
        if (Plasmoid.configuration.notePath) {
            load()
            return
        }
        run("new", (code, out, err) => {
            if (code !== 0) {
                error = failure(code, err, "Couldn't create the note")
                retry.start()
                return
            }
            Plasmoid.configuration.notePath = out.trim()
            load()
        })
    }

    function load() {
        const editsAtRequest = editCount
        readCount += 1
        const thisRead = readCount
        run("read-styled " + quote(Plasmoid.configuration.notePath), (code, out, err) => {
            // A newer read was asked for after this one: its reply decides, not this older one.
            if (thisRead !== readCount)
                return
            // Not an error to try again and again: it stays deleted until someone puts it back.
            deleted = code === 3
            if (deleted) {
                loadFailed = true
                error = ""
                return
            }
            if (code !== 0) {
                loadFailed = true
                error = failure(code, err, "Couldn't open the note")
                retry.start()
                return
            }
            loadFailed = false
            error = ""
            // Typed since this read was asked for, or unsaved text: keep what's shown. The next
            // save checks the file and keeps any version written elsewhere.
            if (editCount !== editsAtRequest || saving || isDirty()) {
                loaded = true
                // Unsaved text (a save may have failed while the file couldn't be read):
                // save it now rather than wait for the next key.
                if (isDirty() && !saving)
                    saveSoon.restart()
                return
            }
            const reply = out.trim()
            const space = reply.indexOf(" ")
            const fp = space < 0 ? reply : reply.slice(0, space)
            // The file still holds what this widget last read or wrote, so the box already
            // shows it: keep the box and its undo. (It can differ slightly from a fresh read,
            // such as a space after bold text that the file keeps plain.)
            if (loaded && fp === fingerprint)
                return
            const onDisk = RT.normalizeWire(decodeURIComponent(space < 0 ? "" : reply.slice(space + 1)))
            fingerprint = fp
            if (onDisk !== text) {
                replacing = true
                text = onDisk
                savedText = text
                replacing = false
                replacedFromDisk()
            } else {
                savedText = onDisk
            }
            loaded = true
        })
    }

    // The folder says the note's file has this time and size now ("" if it isn't there).
    function fileSeen(path, stamp) {
        const known = path === seenPath
        if (known && stamp === seenStamp)
            return
        seenPath = path
        seenStamp = stamp
        // The first look only tells what to compare with: the note is read at the start anyway.
        if (!known)
            return
        // Reading now would be for nothing: what is typed stays, and its save checks the file.
        changedMeanwhile = saving || isDirty()
        if (!changedMeanwhile)
            load()
    }

    function putBack() {
        run("restore " + quote(Plasmoid.configuration.notePath), (code, out, err) => {
            if (code !== 0) {
                deleted = false
                error = failure(code, err, "Couldn't put the note back")
                retry.start()
                return
            }
            Plasmoid.configuration.notePath = out.trim()
            load()
        })
    }

    function save() {
        if (!loaded || saving || !isDirty())
            return
        if (boxEdited) {
            if (flushBox && flushBox() === false) {
                saveSoon.restart()
                return
            }
            boxEdited = false
        }
        if (!isDirty())
            return
        const snapshot = text
        const parts = []
        try {
            const encoded = encodeURIComponent(snapshot).replace(/'/g, "%27")
            let at = 0
            do {
                let end = Math.min(at + partSize, encoded.length)
                if (end < encoded.length) {
                    // Never cut a %XX escape in two.
                    const escape = encoded.lastIndexOf("%", end - 1)
                    if (escape > end - 3)
                        end = escape
                }
                parts.push(encoded.slice(at, end))
                at = end
            } while (at < encoded.length)
        } catch (e) {
            error = "Not saved: " + e
            retry.start()
            return
        }

        saving = true
        const path = quote(Plasmoid.configuration.notePath)
        const expect = fingerprint || "any"
        // Names this save's staging file, so the parts of two saves can never mix.
        const saveId = token.replace(/[^A-Za-z0-9_-]/g, "_") + "-" + commandCount
        const send = n => run("write-styled " + path + " " + expect + " " + saveId + " " + n + " " + parts.length + " '" + parts[n] + "'", (code, out, err) => {
            if (code !== 0) {
                saving = false
                error = failure(code, err, "Not saved")
                retry.start()
                return
            }
            if (n + 1 < parts.length) {
                send(n + 1)
                return
            }
            // "saved <fingerprint>" or "conflict <fingerprint> <path of the copy>"
            const reply = out.trim().split(" ")
            fingerprint = reply[1] || ""
            if (reply[0] === "conflict") {
                const copy = reply.slice(2).join(" ")
                Plasmoid.configuration.notePath = copy
                notice = "This note was changed somewhere else, so that version was kept. Yours is now "
                    + copy.slice(copy.lastIndexOf("/") + 1) + "."
            }
            saving = false
            savedText = snapshot
            error = ""
            deleted = false
            if (isDirty()) {
                saveSoon.restart()
            } else if (changedMeanwhile) {
                // Most often that was this save. The read tells, and then changes nothing.
                changedMeanwhile = false
                load()
            }
        })
        send(0)
    }

    P5Support.DataSource {
        id: exec
        engine: "executable"
        connectedSources: []
        onNewData: (source, data) => {
            disconnectSource(source)
            const done = root.pending[source]
            delete root.pending[source]
            const code = data["exit code"] === undefined ? -1 : data["exit code"]
            if (done)
                done(code, data["stdout"] || "", data["stderr"] || "")
        }
    }

    // Watches the note's folder, so a change made in the app, on the board or by a sync tool
    // shows at once. The system reports it; nothing is checked on a timer.
    // (Qt can't watch a folder with # or ? in its name; there a click into the widget looks.)
    FolderListModel {
        id: folder
        readonly property string path: Plasmoid.configuration.notePath || ""
        readonly property string name: path.slice(path.lastIndexOf("/") + 1)
        folder: path ? "file://" + path.slice(0, path.lastIndexOf("/") + 1).split("/").map(encodeURIComponent).join("/") : ""
        // Only this file; the brackets keep characters that mean something in a filter plain.
        nameFilters: [name.replace(/[*?[]/g, "[$&]")]
        caseSensitive: true
        showDirs: false
        showHidden: true
        sortField: FolderListModel.Unsorted
        onStatusChanged: {
            if (status !== FolderListModel.Ready || !path)
                return
            const there = count > 0 && get(0, "fileName") === name
            root.fileSeen(path, there ? get(0, "fileModified").getTime() + " " + get(0, "fileSize") : "")
        }
    }

    // Saves 0.3 s after the last key, like the app.
    Timer {
        id: saveSoon
        interval: 300
        onTriggered: root.save()
    }

    // After a failure, tries again every 2 s until it works.
    Timer {
        id: retry
        interval: 2000
        onTriggered: !root.loaded || root.loadFailed ? root.start() : root.save()
    }

    fullRepresentation: Rectangle {
        id: note
        Layout.preferredWidth: Kirigami.Units.gridUnit * 16
        Layout.preferredHeight: Kirigami.Units.gridUnit * 16
        // Wide enough for the toolbar and its widest row of colours.
        Layout.minimumWidth: 250
        Layout.minimumHeight: Kirigami.Units.gridUnit * 6
        color: root.noteColor
        radius: Kirigami.Units.cornerRadius

        // The tool whose row of choices is open: "lines", "size", "color", "highlight", "note" or "".
        property string openTool: ""
        // What the toolbar shows: the style at the cursor, or of the selection.
        property var shown: RT.plain()
        // A style chosen with nothing selected, for the next text typed at `typingAt`.
        property var typing: null
        property int typingAt: -1
        property int typingLength: -1

        FontLoader {
            id: inter
            source: Qt.resolvedUrl("../fonts/Inter-Regular.ttf")
        }
        FontLoader {
            source: Qt.resolvedUrl("../fonts/Inter-Bold.ttf")
        }

        // The selection, from its start to its end whichever way it was made.
        function selection() {
            return [Math.min(area.selectionStart, area.selectionEnd), Math.max(area.selectionStart, area.selectionEnd)]
        }

        function refreshShown() {
            if (typing) {
                shown = typing
                return
            }
            const [from, to] = selection()
            // Only the characters around the cursor or selection, not the whole note.
            const a = Math.max(0, from - 1)
            const b = Math.min(area.length, Math.max(to, from + 1))
            const pieces = RT.fromHtml(area.getFormattedText(a, b), root.textColor)
            shown = RT.shownStyle(pieces, from - a, to - a)
        }

        // A toolbar button or shortcut: formats the selection, or with nothing selected, what
        // is typed next.
        function format(kind, value) {
            openTool = ""
            if (!root.loaded)
                return
            const [from, to] = selection()
            if (from === to) {
                typing = RT.changeFor(kind, value, shown)(RT.copyStyle(shown))
                typingAt = area.cursorPosition
                typingLength = area.length
                refreshShown()
                return
            }
            const pieces = RT.fromHtml(area.text, root.textColor)
            const change = RT.changeFor(kind, value, RT.shownStyle(pieces, from, to))
            area.history.beginOwnChange({ from: from, to: to })
            area.show(RT.restyle(pieces, from, to, change), from, to)
            area.history.endOwnChange()
            refreshShown()
        }

        function chooseFor(tool, value) {
            if (tool === "note") {
                openTool = ""
                if (!root.loaded || value === root.noteColorHex)
                    return
                area.history.beginOwnChange(null)
                root.setNoteColor(value)
                area.history.endOwnChange()
            } else if (tool === "lines") {
                format(value)
            } else {
                format(tool, value)
            }
        }

        Rectangle {
            id: toolbar
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.top: parent.top
            height: 32
            color: Qt.rgba(0, 0, 0, 0.08)
            topLeftRadius: note.radius
            topRightRadius: note.radius

            Row {
                anchors.left: parent.left
                anchors.leftMargin: 4
                anchors.verticalCenter: parent.verticalCenter
                spacing: 2

                ToolbarButton {
                    tip: "Bold (Ctrl+B)"
                    checked: note.shown.b
                    onClicked: note.format("bold")
                    QQC2.Label {
                        anchors.centerIn: parent
                        text: "B"
                        color: root.textColor
                        font.family: inter.font.family
                        font.bold: true
                        font.pixelSize: 15
                    }
                }
                ToolbarButton {
                    tip: "Italic (Ctrl+I)"
                    checked: note.shown.i
                    onClicked: note.format("italic")
                    QQC2.Label {
                        anchors.centerIn: parent
                        text: "I"
                        color: root.textColor
                        font.family: inter.font.family
                        font.bold: true
                        font.italic: true
                        font.pixelSize: 15
                    }
                }
                ToolbarButton {
                    tip: "Underline (Ctrl+U) or cross out (Ctrl+Shift+X)"
                    checked: note.openTool === "lines" || note.shown.u || note.shown.x
                    onClicked: note.openTool = note.openTool === "lines" ? "" : "lines"
                    QQC2.Label {
                        anchors.centerIn: parent
                        text: "S"
                        color: root.textColor
                        font.family: inter.font.family
                        font.underline: true
                        font.strikeout: true
                        font.pixelSize: 15
                    }
                }
                ToolbarButton {
                    tip: "Text size"
                    checked: note.openTool === "size"
                    onClicked: note.openTool = note.openTool === "size" ? "" : "size"
                    QQC2.Label {
                        anchors.centerIn: parent
                        text: "Aa"
                        color: root.textColor
                        font.family: inter.font.family
                        font.pixelSize: 15
                    }
                }
                ToolbarButton {
                    tip: "Text colour"
                    checked: note.openTool === "color"
                    onClicked: note.openTool = note.openTool === "color" ? "" : "color"
                    QQC2.Label {
                        anchors.horizontalCenter: parent.horizontalCenter
                        y: 2
                        text: "A"
                        color: root.textColor
                        font.family: inter.font.family
                        font.bold: true
                        font.pixelSize: 15
                    }
                    Rectangle {
                        anchors.horizontalCenter: parent.horizontalCenter
                        y: parent.height - 7
                        width: parent.width - 12
                        height: 3
                        radius: 1
                        color: note.shown.c || root.textColor
                    }
                }
                ToolbarButton {
                    tip: "Highlight"
                    checked: note.openTool === "highlight"
                    onClicked: note.openTool = note.openTool === "highlight" ? "" : "highlight"
                    Rectangle {
                        anchors.fill: parent
                        anchors.margins: 4
                        anchors.topMargin: 6
                        anchors.bottomMargin: 6
                        radius: 3
                        color: note.shown.h || root.highlights[1]
                    }
                    QQC2.Label {
                        anchors.centerIn: parent
                        text: "ab"
                        color: root.textColor
                        font.family: inter.font.family
                        font.pixelSize: 15
                    }
                }
                ToolbarButton {
                    tip: "Note colour"
                    checked: note.openTool === "note"
                    onClicked: note.openTool = note.openTool === "note" ? "" : "note"
                    Rectangle {
                        anchors.centerIn: parent
                        width: 16
                        height: 16
                        radius: 8
                        color: root.noteColor
                        border.width: 1.5
                        border.color: Qt.rgba(0, 0, 0, 0.38)
                    }
                }
            }
        }

        QQC2.ScrollView {
            anchors.fill: parent
            anchors.topMargin: toolbar.height
            anchors.bottomMargin: errorBar.visible ? errorBar.height : 0
            QQC2.ScrollBar.vertical: NoteScrollBar {
                parent: scroller
                x: scroller.width - width
                y: scroller.topPadding
                height: scroller.availableHeight
            }
            id: scroller
            QQC2.ScrollBar.horizontal.policy: QQC2.ScrollBar.AlwaysOff

            QQC2.TextArea {
                id: area
                // True while the box's text is set here rather than typed, so it isn't an edit.
                property bool settingText: false
                property alias history: history

                // Shows `pieces`, keeping the selection between `from` and `to`, and makes them
                // the note's text.
                function show(pieces, from, to) {
                    const cursor = cursorPosition
                    keepView(() => {
                        settingText = true
                        text = RT.toHtml(pieces)
                        settingText = false
                        if (from !== to)
                            select(from, to)
                        else
                            cursorPosition = Math.min(cursor, length)
                    })
                    sync()
                }

                // Runs `change`, which may set the box's text, without moving what is on screen.
                // Setting the text puts the cursor at the start, and the view with it.
                function keepView(change) {
                    const view = scroller.contentItem
                    const y = view.contentY
                    change()
                    view.contentY = Math.max(0, Math.min(y, view.contentHeight - view.height))
                }

                // Scrolls just enough to show the cursor; not at all when it is on screen.
                function showCursor() {
                    const view = scroller.contentItem
                    const top = cursorRectangle.y - topPadding
                    const bottom = cursorRectangle.y + cursorRectangle.height + bottomPadding
                    if (top < view.contentY)
                        view.contentY = Math.max(0, top)
                    else if (bottom > view.contentY + view.height)
                        view.contentY = bottom - view.height
                }

                // Scrolls to the text between `from` and `to`, unless some of it is on screen.
                function showRange(from, to) {
                    const view = scroller.contentItem
                    const last = positionToRectangle(to)
                    if (positionToRectangle(from).y >= view.contentY + view.height || last.y + last.height <= view.contentY)
                        showCursor()
                }

                // The note's text from what the box shows.
                // Returns false when it has to wait: a paste during a word being composed left
                // characters in the box that are only removed once the word is committed
                // (`finishing`, when the box closes, never waits).
                function sync(finishing) {
                    if (!root.loaded)
                        return true
                    const shown = getText(0, length)
                    if (!finishing && inputMethodComposing && RT.objectPositions(shown).length) {
                        root.boxEdited = true
                        return false
                    }
                    root.boxEdited = false
                    let pieces = RT.fromHtml(text, root.textColor)
                    // Every character the box shows must be in what is saved. If Qt's HTML ever
                    // leaves some out, the text is saved without its formatting rather than lost.
                    if (!RT.samePlainText(shown, RT.plainText(pieces))) {
                        pieces = [{ text: RT.normalizePlain(shown), style: RT.plain() }]
                        root.notice = "Part of this note's formatting couldn't be read, so it was saved without formatting."
                        // Show it as saved, so the box and the file agree again (not while a word
                        // is being composed, which that would wipe).
                        const plainText = pieces
                        Qt.callLater(() => {
                            if (!area.inputMethodComposing)
                                area.show(plainText, area.cursorPosition, area.cursorPosition)
                        })
                    }
                    root.text = RT.toWire(root.noteColorHex, pieces)
                    return true
                }

                // Shows the note's text, as read from its file.
                function showNote() {
                    settingText = true
                    text = RT.toHtml(RT.fromWire(root.text).pieces)
                    settingText = false
                    history.reset()
                }

                // Text typed with a style chosen beforehand gets that style.
                function applyTyping() {
                    const style = note.typing
                    const from = note.typingAt
                    const to = cursorPosition
                    note.typing = null
                    if (!style || to <= from)
                        return
                    // A new line keeps the chosen style for the text typed after it.
                    if (/^[\u2028\u2029\n]+$/.test(getText(from, to))) {
                        note.typing = style
                        note.typingAt = to
                        note.typingLength = length
                        return
                    }
                    const pieces = RT.fromHtml(text, root.textColor)
                    show(RT.restyle(pieces, from, to, () => RT.copyStyle(style)), to, to)
                    note.refreshShown()
                }

                // Set while a key is handled, so a change without one (a paste from the menu or
                // the middle button) can be cleaned up like Ctrl+V.
                property bool keyChange: false
                property int keyTextLength: 0
                property int lastLength: 0
                // A paste landed while a word was being composed; it is checked once committed.
                property bool pastedWhileComposing: false

                // Keeps only what a note can store, so the box looks the same before and after
                // the note is reopened, and its positions match the saved text.
                function cleanUp() {
                    // Never while a word is being composed with an input method: it would wipe it.
                    if (inputMethodComposing)
                        return
                    show(RT.fromHtml(text, root.textColor), cursorPosition, cursorPosition)
                    history.moved()
                    history.endTyping()
                }

                // Removes characters Qt can't write out as HTML (a U+FFFC with no object makes
                // it drop the words around it) from the box itself, before anything reads it.
                function dropObjects(from, to) {
                    const found = RT.objectPositions(getText(from, to))
                    if (!found.length)
                        return
                    settingText = true
                    for (const i of found)
                        remove(from + i, from + i + 1)
                    settingText = false
                }

                onTextChanged: {
                    const grew = length - lastLength
                    lastLength = length
                    if (settingText)
                        return
                    // A key adds only the characters just before the cursor; anything else (a
                    // paste, an input method's commit) is checked whole. While a word is being
                    // composed, the box is checked once it is committed.
                    if (inputMethodComposing && !keyChange && grew !== 0)
                        pastedWhileComposing = true
                    if (!inputMethodComposing) {
                        if (keyChange)
                            dropObjects(Math.max(0, cursorPosition - Math.max(1, keyTextLength)), cursorPosition)
                        else if (root.loaded)
                            dropObjects(0, length)
                    }
                    history.edited()
                    // A change without a key (a paste from the menu or the middle button) is
                    // cleaned up like Ctrl+V.
                    if (!keyChange && grew !== 1 && root.loaded)
                        Qt.callLater(cleanUp)
                    // Deleting drops a style chosen for typing, like moving away does.
                    if (note.typing && length <= note.typingLength)
                        note.typing = null
                    if (root.loaded) {
                        root.boxEdited = true
                        root.editCount += 1
                        saveSoon.restart()
                    }
                    if (note.typing && cursorPosition - (length - note.typingLength) === note.typingAt)
                        Qt.callLater(applyTyping)
                    // A word is done: the next one undoes separately, like in the app. In a very long
                    // note a step for each word would slow typing down, so there a pause ends it.
                    if (keyChange && grew === 1 && length <= history.wordStepsUpTo
                            && /\s/.test(getText(cursorPosition - 1, cursorPosition)))
                        Qt.callLater(history.endTyping)
                    Qt.callLater(note.refreshShown)
                }
                // This box's own copy function, so a box closing never unsets a newer box's.
                property var flush: null
                Component.onCompleted: {
                    flush = () => sync()
                    root.flushBox = flush
                    showNote()
                }
                // A paste made while a word was being composed is checked and cleaned up once
                // the word is committed or cancelled.
                onInputMethodComposingChanged: {
                    if (inputMethodComposing || !pastedWhileComposing || !root.loaded)
                        return
                    pastedWhileComposing = false
                    dropObjects(0, length)
                    Qt.callLater(cleanUp)
                }
                Component.onDestruction: {
                    // Closing: a word being composed no longer matters, so the box can be
                    // cleaned before its last save.
                    if (root.loaded)
                        dropObjects(0, length)
                    sync(true)
                    if (root.flushBox === flush)
                        root.flushBox = null
                }
                textFormat: TextEdit.RichText
                wrapMode: TextEdit.Wrap
                readOnly: !root.loaded
                persistentSelection: true
                color: root.textColor
                selectionColor: "#3d7be0"
                selectedTextColor: "#ffffff"
                placeholderText: root.loaded ? "Write something…" : ""
                placeholderTextColor: Qt.rgba(0, 0, 0, 0.4)
                font.family: inter.status === FontLoader.Ready ? inter.font.family : Kirigami.Theme.defaultFont.family
                font.pixelSize: 16
                padding: Kirigami.Units.largeSpacing
                // Room for the scroll bar, which is drawn over the note's right edge.
                rightPadding: Kirigami.Units.largeSpacing + 8
                background: null
                onCursorPositionChanged: {
                    Qt.callLater(history.cursorMoved)
                    // Moving away drops a style chosen for typing; typing itself doesn't.
                    if (note.typing && length === note.typingLength && cursorPosition !== note.typingAt)
                        note.typing = null
                    Qt.callLater(note.refreshShown)
                }
                onSelectionStartChanged: Qt.callLater(note.refreshShown)
                onSelectionEndChanged: Qt.callLater(note.refreshShown)
                Connections {
                    target: root
                    // Keeps the cursor and the view where they were when an edit made elsewhere
                    // is loaded.
                    function onReplacedFromDisk() {
                        const cursor = area.cursorPosition
                        area.keepView(() => {
                            area.showNote()
                            area.cursorPosition = Math.min(cursor, area.length)
                        })
                    }
                }
                // Picks up what the folder doesn't report: an editor that writes into the file
                // itself instead of replacing it.
                onActiveFocusChanged: if (activeFocus && root.loaded && !root.isDirty() && !root.saving) root.load()

                Keys.onPressed: event => {
                    if (!history.continues() || event.matches(StandardKey.Paste))
                        history.endTyping()
                    keyChange = true
                    keyTextLength = event.text.length
                    Qt.callLater(() => area.keyChange = false)
                    note.openTool = ""
                    const ctrl = (event.modifiers & Qt.ControlModifier) && !(event.modifiers & Qt.AltModifier)
                    if (event.matches(StandardKey.Undo)) {
                        history.undo()
                        event.accepted = true
                    } else if (event.matches(StandardKey.Redo)) {
                        history.redo()
                        event.accepted = true
                    } else if (ctrl && event.isAutoRepeat && [Qt.Key_B, Qt.Key_I, Qt.Key_U, Qt.Key_X].includes(event.key)) {
                        // Held down, these would switch the style on and off again and again.
                        event.accepted = true
                    } else if (ctrl && event.key === Qt.Key_B) {
                        note.format("bold")
                        event.accepted = true
                    } else if (ctrl && event.key === Qt.Key_I) {
                        note.format("italic")
                        event.accepted = true
                    } else if (ctrl && event.key === Qt.Key_U) {
                        note.format("underline")
                        event.accepted = true
                    } else if (ctrl && (event.modifiers & Qt.ShiftModifier) && event.key === Qt.Key_X) {
                        note.format("strike")
                        event.accepted = true
                    } else if (event.matches(StandardKey.Paste)) {
                        // A paste is checked whole, like one from the menu.
                        keyChange = false
                        // Pasted rich text keeps only what a note can store, so it looks the
                        // same before and after the note is reopened.
                        Qt.callLater(area.cleanUp)
                    }
                }

                // Undo and redo of typing and formatting alike. Formatting replaces the box's
                // text, which clears Qt's own history, so the history is kept here: each step is
                // the box on the other side of a change, and where in the text the change was, so
                // undo and redo go to the change and not to wherever the cursor was last.
                QtObject {
                    id: history
                    property var undoStack: []
                    property var redoStack: []
                    property var stable: null   // the box after the last finished change
                    property bool typing: false // inside a run of typing that undoes at once
                    readonly property int wordStepsUpTo: 20000

                    function snapshot() {
                        return { html: area.text, length: area.length, color: root.noteColorHex }
                    }
                    function reset() {
                        undoStack = []
                        redoStack = []
                        typing = false
                        stable = snapshot()
                    }
                    // `where` is {end}: the cursor right after an edit, {from, to}: the text that
                    // was formatted, or null: the note's colour, which is nowhere in the text.
                    function remember(state, where) {
                        if (!state)
                            return
                        undoStack.push({ state: state, where: where })
                        // At most 1000 steps, and at most about 16 MB of them in a long note.
                        let size = 0
                        for (const s of undoStack)
                            size += s.state.html.length
                        while (undoStack.length > 1 && (undoStack.length > 1000 || size > 8000000))
                            size -= undoStack.shift().state.html.length
                        redoStack = []
                    }
                    function endTyping() {
                        pause.stop()
                        // Never a snapshot of a box in the middle of composing a word while a
                        // paste made then still holds characters Qt can't write out.
                        if (area.inputMethodComposing && area.pastedWhileComposing) {
                            pause.restart()
                            return
                        }
                        if (typing) {
                            typing = false
                            stable = snapshot()
                        }
                    }
                    // Typing (or a paste) changed the box.
                    function edited() {
                        if (!typing) {
                            remember(stable, null)
                            typing = true
                        }
                        moved()
                        pause.restart()
                    }
                    // Whether the next key would carry on the run of typing: the cursor is still at
                    // its end, with nothing selected.
                    function continues() {
                        const last = undoStack[undoStack.length - 1]
                        return !typing || (area.selectionStart === area.selectionEnd
                            && !!last && last.where.end === area.cursorPosition)
                    }
                    function cursorMoved() {
                        if (!area.inputMethodComposing && !continues())
                            endTyping()
                    }
                    // The run of typing now ends at the cursor.
                    function moved() {
                        if (typing && undoStack.length)
                            undoStack[undoStack.length - 1].where = { end: area.cursorPosition }
                    }
                    function beginOwnChange(where) {
                        endTyping()
                        remember(stable, where)
                    }
                    function endOwnChange() {
                        stable = snapshot()
                    }
                    // Shows `state` with the cursor at `end`, or the text `where` selected.
                    function restore(state, where, end) {
                        note.typing = null
                        root.setNoteColor(state.color)
                        if (!where) {
                            stable = state
                            return
                        }
                        area.keepView(() => {
                            area.settingText = true
                            area.text = state.html
                            area.settingText = false
                            if (where.to !== undefined)
                                area.select(where.from, where.to)
                            else
                                area.cursorPosition = Math.max(0, Math.min(end, area.length))
                        })
                        if (where.to !== undefined)
                            area.showRange(where.from, where.to)
                        else
                            area.showCursor()
                        stable = state
                        area.sync()
                        note.refreshShown()
                    }
                    // Ends a word being composed, so undo and redo start from the text as typed.
                    function commitWord() {
                        if (area.inputMethodComposing)
                            Qt.inputMethod.commit()
                    }
                    function undo() {
                        commitWord()
                        endTyping()
                        if (!undoStack.length)
                            return
                        const step = undoStack.pop()
                        redoStack.push({ state: stable, where: step.where })
                        // What follows the change is the same on both sides of it.
                        const end = step.where ? step.state.length - (stable.length - step.where.end) : 0
                        restore(step.state, step.where, end)
                    }
                    function redo() {
                        commitWord()
                        endTyping()
                        if (!redoStack.length)
                            return
                        const step = redoStack.pop()
                        undoStack.push({ state: stable, where: step.where })
                        restore(step.state, step.where, step.where ? step.where.end : 0)
                    }
                }
                Timer {
                    id: pause
                    // Typing after a second's pause undoes separately, like in the app.
                    interval: 1000
                    onTriggered: history.endTyping()
                }
            }
        }

        // Closes an open row of choices when you click anywhere else.
        MouseArea {
            anchors.fill: parent
            visible: note.openTool !== ""
            onClicked: note.openTool = ""
        }

        Rectangle {
            id: choices
            visible: note.openTool !== ""
            readonly property var values: note.openTool === "lines" ? root.lines
                : note.openTool === "size" ? root.sizes
                : note.openTool === "color" ? root.textColors
                : note.openTool === "highlight" ? root.highlights
                : root.noteColors
            readonly property var current: note.openTool === "size" ? note.shown.s
                : note.openTool === "color" ? note.shown.c
                : note.openTool === "highlight" ? note.shown.h
                : root.noteColorHex
            readonly property int toolIndex: ["lines", "size", "color", "highlight", "note"].indexOf(note.openTool) + 2
            x: Math.max(0, Math.min(4 + 28 * toolIndex, note.width - width - 4))
            y: toolbar.height - 2
            width: 12 + 28 * values.length - 4
            height: 36
            radius: 8
            color: "#fdfdfb"
            border.width: 1
            border.color: Qt.rgba(0, 0, 0, 0.19)

            Row {
                anchors.centerIn: parent
                spacing: 4
                Repeater {
                    model: choices.values
                    delegate: Item {
                        required property var modelData
                        width: 24
                        height: 24
                        // Underline and cross out can both be on.
                        readonly property bool isCurrent: note.openTool === "lines"
                            ? (modelData === "underline" ? note.shown.u : note.shown.x)
                            : modelData === choices.current
                        readonly property bool isLetter: note.openTool === "lines" || note.openTool === "size"

                        Rectangle {
                            anchors.fill: parent
                            anchors.margins: -2
                            radius: 6
                            color: Qt.rgba(0, 0, 0, swatchMouse.containsMouse ? 0.08 : 0)
                        }
                        // A letter that shows the choice: underlined, crossed out or that size.
                        QQC2.Label {
                            visible: parent.isLetter
                            anchors.centerIn: parent
                            text: note.openTool === "size" ? "A" : modelData === "underline" ? "U" : "S"
                            font.underline: modelData === "underline"
                            font.strikeout: modelData === "strike"
                            color: root.textColor
                            font.family: inter.font.family
                            font.pixelSize: typeof modelData === "number" ? modelData : 16
                            Rectangle {
                                anchors.centerIn: parent
                                width: 24
                                height: 24
                                radius: 5
                                z: -1
                                visible: parent.parent.isCurrent
                                color: Qt.rgba(0, 0, 0, 0.12)
                            }
                        }
                        // Colours: a dot, ringed when it's the current one.
                        Rectangle {
                            visible: !parent.isLetter
                            anchors.centerIn: parent
                            width: 18
                            height: 18
                            radius: 9
                            color: modelData || (note.openTool === "color" ? root.textColor
                                : note.openTool === "note" ? root.defaultNoteColor : "#ffffff")
                            border.width: 1
                            border.color: Qt.rgba(0, 0, 0, 0.25)
                            // "No highlight": a red slash through a white dot.
                            Rectangle {
                                visible: note.openTool === "highlight" && !modelData
                                anchors.centerIn: parent
                                width: 2
                                height: 14
                                rotation: 45
                                color: "#c62828"
                            }
                            Rectangle {
                                visible: parent.parent.isCurrent
                                anchors.centerIn: parent
                                width: 26
                                height: 26
                                radius: 13
                                color: "transparent"
                                border.width: 2
                                border.color: Qt.rgba(0.13, 0.13, 0.13, 0.75)
                            }
                        }
                        MouseArea {
                            id: swatchMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: note.chooseFor(note.openTool, parent.modelData)
                        }
                    }
                }
            }
        }

        Rectangle {
            id: errorBar
            visible: root.error !== "" || root.notice !== "" || root.deleted
            anchors.left: parent.left
            anchors.right: parent.right
            anchors.bottom: parent.bottom
            height: errorLabel.implicitHeight + Kirigami.Units.smallSpacing * 2
            color: root.error !== "" ? "#c62828" : "#5d5a3c"
            radius: Kirigami.Units.cornerRadius

            QQC2.Label {
                id: errorLabel
                anchors.fill: parent
                anchors.margins: Kirigami.Units.smallSpacing
                text: root.error !== "" ? root.error
                    : root.deleted ? "This note was deleted. <u>Put it back</u>" : root.notice
                textFormat: root.error === "" && root.deleted ? Text.StyledText : Text.PlainText
                color: "#ffffff"
                wrapMode: Text.Wrap
                verticalAlignment: Text.AlignVCenter
            }

            MouseArea {
                anchors.fill: parent
                enabled: root.error === ""
                cursorShape: root.deleted ? Qt.PointingHandCursor : Qt.ArrowCursor
                onClicked: root.deleted ? root.putBack() : root.notice = ""
            }
        }
    }
}
