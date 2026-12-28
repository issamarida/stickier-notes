// Editing in the widget's text box: what typing, undo and formatting do to the text, the cursor
// and the place you are scrolled to. Run it with widget/tests/run-editing.mjs.
import QtQuick
import QtTest
import "richtext.js" as RT

Item {
    width: 300
    height: 260

    Component {
        id: widget
        Widget {
            width: 300
            height: 260
        }
    }

    TestCase {
        name: "editing"
        when: windowShown

        property var w: null
        readonly property var area: w ? w.box.area : null
        readonly property var view: w ? w.box.scroller.contentItem : null

        // Opens a note of `count` lines: "line 0", "line 1"…
        function open(count) {
            const lines = []
            for (let i = 0; i < count; i++)
                lines.push("line " + i)
            w = widget.createObject(parent, {
                disk: RT.toWire("", [{ text: lines.join("\n"), style: RT.plain() }])
            })
            tryCompare(w, "loaded", true)
            settle()
        }
        function cleanup() {
            w.destroy()
            w = null
            wait(0)
        }
        // Lets delayed work (Qt.callLater, layout) finish.
        function settle() {
            wait(20)
        }

        function text() {
            return area.getText(0, area.length).replace(/[\u2028\u2029]/g, "\n")
        }
        function line(n) {
            return text().split("\n")[n]
        }
        function startOf(n) {
            return text().split("\n").slice(0, n).reduce((at, l) => at + l.length + 1, 0)
        }
        // Puts the cursor in line `n`, after "line", as a click there would.
        function goTo(n) {
            area.forceActiveFocus()
            area.cursorPosition = startOf(n) + 4
            settle()
        }
        function type(keys) {
            for (const key of keys)
                keyClick(key)
            settle()
        }
        function undo() {
            keyClick(Qt.Key_Z, Qt.ControlModifier)
            settle()
        }
        function redo() {
            keyClick(Qt.Key_Z, Qt.ControlModifier | Qt.ShiftModifier)
            settle()
        }
        // Waits until a pause ends the run of typing, as a second without a key does.
        function pause() {
            tryCompare(w.box.history, "typing", false, 3000)
        }
        function cursorLine() {
            return text().slice(0, area.cursorPosition).split("\n").length - 1
        }
        function verifyCursorShown() {
            const r = area.cursorRectangle
            verify(r.y >= view.contentY - 1 && r.y + r.height <= view.contentY + view.height + 1,
                "the cursor is at " + r.y + ", the view shows " + view.contentY + " to " + (view.contentY + view.height))
        }

        function test_typing_is_saved_and_undone() {
            open(3)
            goTo(1)
            type("abc")
            compare(line(1), "lineabc 1")
            tryVerify(() => w.disk.includes("lineabc 1"))
            undo()
            compare(line(1), "line 1")
            redo()
            compare(line(1), "lineabc 1")
        }

        // Undo used to put the cursor where it was after the edit before, often the end of the
        // note, and scroll there.
        function test_undo_stays_at_the_undone_text() {
            open(60)
            goTo(59)
            type("end")
            pause()
            goTo(5)
            const before = view.contentY
            type("abc")
            undo()
            compare(line(5), "line 5")
            compare(cursorLine(), 5)
            compare(view.contentY, before)
            redo()
            compare(line(5), "lineabc 5")
            compare(area.cursorPosition, startOf(5) + 7)
            compare(view.contentY, before)
        }
        function test_undo_goes_to_the_change_when_it_is_off_screen() {
            open(60)
            goTo(5)
            type("abc")
            pause()
            goTo(59)
            undo()
            compare(line(5), "line 5")
            compare(cursorLine(), 5)
            verifyCursorShown()
            goTo(59)
            redo()
            compare(cursorLine(), 5)
            verifyCursorShown()
        }
        function test_undo_of_a_deletion_ends_after_the_text_it_brings_back() {
            open(60)
            goTo(59)
            type("end")
            pause()
            area.select(startOf(20), startOf(23))
            keyClick(Qt.Key_Delete)
            settle()
            compare(line(20), "line 23")
            undo()
            compare(line(20), "line 20")
            compare(area.cursorPosition, startOf(23))
            verifyCursorShown()
        }
        function test_undo_of_bold_selects_the_text_it_changed() {
            open(60)
            goTo(59)
            type("end")
            pause()
            goTo(30)
            const [from, to] = [startOf(30), startOf(30) + 4]
            area.select(from, to)
            settle()
            keyClick(Qt.Key_B, Qt.ControlModifier)
            settle()
            verify(w.box.shown.b)
            undo()
            verify(!w.box.shown.b)
            compare([area.selectionStart, area.selectionEnd], [from, to])
            verifyCursorShown()
            redo()
            verify(w.box.shown.b)
            compare([area.selectionStart, area.selectionEnd], [from, to])
        }

        function test_formatting_does_not_scroll() {
            open(60)
            goTo(30)
            view.contentY += 60
            const before = view.contentY
            area.select(startOf(35), startOf(35) + 4)
            settle()
            compare(view.contentY, before)
            keyClick(Qt.Key_B, Qt.ControlModifier)
            settle()
            verify(w.box.shown.b)
            compare(view.contentY, before)
            // Text typed with a style chosen beforehand is restyled too.
            area.cursorPosition = startOf(36) + 4
            settle()
            keyClick(Qt.Key_I, Qt.ControlModifier)
            type("x")
            verify(w.box.shown.i)
            compare(view.contentY, before)
        }
        function test_paste_does_not_scroll() {
            open(60)
            goTo(30)
            view.contentY += 60
            const before = view.contentY
            area.select(startOf(35), startOf(35) + 4)
            area.copy()
            area.cursorPosition = startOf(36)
            settle()
            compare(view.contentY, before)
            keyClick(Qt.Key_V, Qt.ControlModifier)
            settle()
            compare(line(36), "lineline 36")
            compare(view.contentY, before)
        }

        // The note was changed by a sync tool or another program.
        function test_a_change_on_disk_keeps_your_place() {
            open(60)
            goTo(30)
            type("x")
            tryVerify(() => w.disk.includes("linex 30") && !w.isDirty() && !w.saving)
            const [cursor, before] = [area.cursorPosition, view.contentY]
            w.disk += "\nadded elsewhere"
            w.version += 1
            w.load()
            tryVerify(() => text().endsWith("added elsewhere"))
            settle()
            compare(area.cursorPosition, cursor)
            compare(view.contentY, before)
        }

        // The folder reports that the note's file changed.
        function changeOnDisk(added) {
            w.disk += added
            w.version += 1
            w.fileSeen("/note.md", "changed " + w.version)
        }

        function test_a_change_elsewhere_shows_at_once() {
            open(3)
            w.fileSeen("/note.md", "as it was")
            changeOnDisk("\nadded elsewhere")
            tryVerify(() => text().endsWith("added elsewhere"))
            // The same again, as when another note in the folder changes: nothing to read.
            const reads = w.readCount
            w.fileSeen("/note.md", "changed " + w.version)
            compare(w.readCount, reads)
            // Another file (a conflict copy became this widget's note): only remembered.
            w.fileSeen("/copy.md", "new")
            compare(w.readCount, reads)
        }

        function test_a_change_elsewhere_leaves_what_is_being_typed() {
            open(3)
            w.fileSeen("/note.md", "as it was")
            goTo(1)
            type("abc")
            const reads = w.readCount
            changeOnDisk("\nadded elsewhere")
            compare(w.readCount, reads, "it waits for the save")
            compare(line(1), "lineabc 1")
            // The save is what settles it (the program keeps the other version). Then it looks.
            tryVerify(() => w.readCount > reads && !w.saving && !w.isDirty())
            settle()
            compare(line(1), "lineabc 1")
            undo()
            compare(line(1), "line 1", "its own save doesn't cost it its undo")
        }

        function test_a_note_deleted_and_put_back_elsewhere() {
            open(3)
            const before = text()
            w.fileSeen("/note.md", "as it was")
            w.gone = true
            w.fileSeen("/note.md", "")
            tryCompare(w, "deleted", true)
            w.gone = false
            w.fileSeen("/note.md", "as it was")
            tryCompare(w, "deleted", false)
            compare(text(), before)
            compare(w.error, "")
        }

        // The note was deleted on the app's board.
        function test_a_deleted_note_is_put_back() {
            open(3)
            const before = text()
            w.gone = true
            w.load()
            tryCompare(w, "deleted", true)
            compare(w.error, "")
            const reads = w.reads
            wait(2300)
            compare(w.reads, reads, "it doesn't ask again and again")
            w.putBack()
            tryCompare(w, "deleted", false)
            compare(w.loaded, true)
            compare(text(), before)
            // Typed into a note that is deleted: the save brings it back.
            w.gone = true
            w.load()
            tryCompare(w, "deleted", true)
            goTo(1)
            type("x")
            tryVerify(() => w.disk.includes("linex 1"))
            tryCompare(w, "deleted", false)
        }

        function test_typing_is_undone_word_by_word() {
            open(3)
            goTo(1)
            type("one two three")
            undo()
            compare(line(1), "lineone two  1")
            undo()
            compare(line(1), "lineone  1")
            redo()
            compare(line(1), "lineone two  1")
            undo()
            undo()
            compare(line(1), "line 1")
        }

        function test_edits_in_two_places_are_undone_one_at_a_time() {
            open(60)
            goTo(5)
            type("abc")
            goTo(8)
            type("def")
            undo()
            compare([line(5), line(8)], ["lineabc 5", "line 8"])
            compare(cursorLine(), 8)
            undo()
            compare(line(5), "line 5")
            compare(cursorLine(), 5)
        }
        function test_typing_over_a_selection_is_a_step_of_its_own() {
            open(3)
            goTo(1)
            type("abc")
            keyClick(Qt.Key_Left, Qt.ShiftModifier)
            keyClick(Qt.Key_X)
            settle()
            compare(line(1), "lineabx 1")
            undo()
            compare(line(1), "lineabc 1")
        }

        function test_undo_takes_back_the_note_colour() {
            open(60)
            goTo(5)
            type("abc")
            pause()
            const before = view.contentY
            w.box.chooseFor("note", "#ffd6e7")
            compare(w.noteColorHex, "#ffd6e7")
            undo()
            compare(w.noteColorHex, "")
            compare(line(5), "lineabc 5")
            compare(view.contentY, before)
            redo()
            compare(w.noteColorHex, "#ffd6e7")
            tryVerify(() => w.disk.startsWith("#ffd6e7"))
            undo()
            undo()
            compare(line(5), "line 5")
            compare(w.noteColorHex, "")
        }

        function test_typing_after_a_paste_is_a_step_of_its_own() {
            open(3)
            area.select(startOf(0), startOf(0) + 4)
            area.copy()
            goTo(1)
            keyClick(Qt.Key_V, Qt.ControlModifier)
            settle()
            type("ab")
            compare(line(1), "linelineab 1")
            undo()
            compare(line(1), "lineline 1")
            compare(area.cursorPosition, startOf(1) + 8)
            undo()
            compare(line(1), "line 1")
        }

        function test_undo_of_formatting_taller_than_the_note_does_not_scroll_data() {
            return [{ tag: "lines 2 to 55", from: 2, to: 55 }, { tag: "everything", from: 0, to: 59 }]
        }
        function test_undo_of_formatting_taller_than_the_note_does_not_scroll(data) {
            open(60)
            goTo(2)
            area.select(startOf(data.from), startOf(data.to) + 6)
            settle()
            view.contentY = 100
            settle()
            keyClick(Qt.Key_B, Qt.ControlModifier)
            settle()
            undo()
            compare(view.contentY, 100)
            keyClick(Qt.Key_Z, Qt.ControlModifier | Qt.ShiftModifier)
            settle()
            compare(view.contentY, 100)
        }

        function test_undo_reaches_back_hundreds_of_words() {
            open(1)
            goTo(0)
            for (let i = 0; i < 230; i++) {
                keyClick(Qt.Key_A)
                keyClick(Qt.Key_Space)
                wait(0)
            }
            settle()
            for (let i = 0; i < 240; i++) {
                keyClick(Qt.Key_Z, Qt.ControlModifier)
                wait(0)
            }
            compare(text(), "line 0")
        }

        function test_underline_and_cross_out_from_the_toolbar() {
            open(3)
            goTo(1)
            const [from, to] = [startOf(1), startOf(1) + 4]
            area.select(from, to)
            settle()
            w.box.chooseFor("lines", "strike")
            settle()
            verify(w.box.shown.x && !w.box.shown.u)
            w.box.chooseFor("lines", "underline")
            settle()
            verify(w.box.shown.x && w.box.shown.u)
            tryVerify(() => w.disk.includes(RT.PIECE + "u,x" + RT.STYLE_END + "line"))
            undo()
            verify(w.box.shown.x && !w.box.shown.u)
            compare([area.selectionStart, area.selectionEnd], [from, to])
        }

        function test_underline_and_cross_out_keys() {
            open(3)
            goTo(1)
            area.select(startOf(1), startOf(1) + 4)
            settle()
            keyClick(Qt.Key_U, Qt.ControlModifier)
            settle()
            verify(w.box.shown.u)
            keyClick(Qt.Key_X, Qt.ControlModifier | Qt.ShiftModifier)
            settle()
            verify(w.box.shown.u && w.box.shown.x)
            compare(line(1), "line 1")
            keyClick(Qt.Key_U, Qt.ControlModifier)
            settle()
            verify(!w.box.shown.u && w.box.shown.x)
            // With nothing selected, what is typed next is crossed out.
            area.cursorPosition = startOf(2) + 6
            settle()
            keyClick(Qt.Key_X, Qt.ControlModifier | Qt.ShiftModifier)
            type("ab")
            tryVerify(() => w.disk.endsWith(RT.PIECE + "x" + RT.STYLE_END + "ab"))
        }
    }
}
