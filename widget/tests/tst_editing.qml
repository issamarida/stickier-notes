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
    }
}
