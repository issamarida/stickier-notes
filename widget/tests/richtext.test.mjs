// Tests for widget/package/contents/ui/richtext.js. Run: node --test widget/tests/
import { test } from "node:test"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"

const src = readFileSync(new URL("../package/contents/ui/richtext.js", import.meta.url), "utf8")
const names = ["plain", "normalizeWire", "samePlainText", "objectPositions", "normalizePlain", "toWire", "fromWire", "fromHtml", "toHtml", "restyle", "shownStyle", "styleAt", "changeFor", "plainText", "canonical"]
const rt = new Function(src.replace(/^\.pragma library$/m, "") + `\nreturn { ${names.join(", ")} }`)()

const style = (o) => Object.assign(rt.plain(), o)

// What Qt 6.12's text box reported for a note with bold, a coloured highlight, a size, an empty
// line and a line break inside a paragraph (captured with qml6, see widget/tests/qt-roundtrip.qml).
const QT_HTML = `<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.0//EN" "http://www.w3.org/TR/REC-html40/strict.dtd">
<html><head><meta name="qrichtext" content="1" /><meta charset="utf-8" /><style type="text/css">
p, li { white-space: pre-wrap; }
</style></head><body style=" font-family:'Inter'; font-size:16px; font-weight:400; font-style:normal;">
<p style=" margin-top:0px; margin-bottom:0px; margin-left:0px; margin-right:0px; -qt-block-indent:0; text-indent:0px;"><span style=" font-weight:700;">bold</span> a  &lt;b&gt; &amp;<br /><span style=" font-size:20px; color:#c62828; background-color:#ffd54f;">red</span></p>
<p style="-qt-paragraph-type:empty; margin-top:0px; margin-bottom:0px; margin-left:0px; margin-right:0px; -qt-block-indent:0; text-indent:0px;"><br /></p>
<p style=" margin-top:0px; margin-bottom:0px; margin-left:0px; margin-right:0px; -qt-block-indent:0; text-indent:0px;">end</p></body></html>`

test("reads Qt's HTML", () => {
    const pieces = rt.fromHtml(QT_HTML, "#202020")
    assert.equal(rt.plainText(pieces), "bold a  <b> &\nred\n\nend")
    assert.deepEqual(pieces[0], { text: "bold", style: style({ b: true }) })
    assert.deepEqual(pieces[2], { text: "red", style: style({ s: 20, c: "#c62828", h: "#ffd54f" }) })
})

test("the wire format matches the Rust side", () => {
    // The same note as src/format.rs's `wire_matches_the_widget` test.
    const wire = "#d3ecff\u001e\u001fplain \u001eb\u001fbold\u001e\u001f\n\u001ei,u,x,s20,c#c62828,h#ffd54f\u001fx"
    const { color, pieces } = rt.fromWire(wire)
    assert.equal(color, "#d3ecff")
    assert.equal(rt.toWire(color, pieces), wire)
})

test("line breaks never carry a style and equal neighbours merge", () => {
    const pieces = rt.canonical([
        { text: "a\nb", style: style({ b: true }) },
        { text: "c", style: style({ b: true }) },
        { text: "", style: style({ i: true }) },
        { text: "d", style: style({ s: 16 }) },
    ])
    assert.equal(rt.toWire("", pieces), "\u001eb\u001fa\u001e\u001f\n\u001eb\u001fbc\u001e\u001fd")
})

test("toHtml then fromHtml gives the same pieces", () => {
    const pieces = rt.canonical([
        { text: "  two spaces\t", style: style({}) },
        { text: "B", style: style({ b: true, i: true }) },
        { text: "\n\n<&>", style: style({}) },
        { text: "big", style: style({ s: 26, h: "#b9f6ca" }) },
        { text: "under", style: style({ u: true }) },
        { text: "out", style: style({ x: true, c: "#c62828" }) },
        { text: "both", style: style({ u: true, x: true }) },
        { text: "\n", style: style({}) },
    ])
    assert.deepEqual(rt.fromHtml(rt.toHtml(pieces), ""), pieces)
})

test("bold on a selection, and off again when all of it is bold", () => {
    let pieces = rt.canonical([{ text: "make this bold", style: rt.plain() }])
    let shown = rt.shownStyle(pieces, 10, 14)
    pieces = rt.restyle(pieces, 10, 14, rt.changeFor("bold", null, shown))
    assert.equal(rt.toWire("", pieces), "\u001e\u001fmake this \u001eb\u001fbold")
    shown = rt.shownStyle(pieces, 10, 14)
    assert.equal(shown.b, true)
    pieces = rt.restyle(pieces, 10, 14, rt.changeFor("bold", null, shown))
    assert.equal(rt.toWire("", pieces), "\u001e\u001fmake this bold")
})

test("crossing out and underlining switch on and off separately", () => {
    let pieces = rt.fromWire("\u001e\u001fbuy milk").pieces
    const press = (kind) => {
        pieces = rt.restyle(pieces, 4, 8, rt.changeFor(kind, null, rt.shownStyle(pieces, 4, 8)))
        return rt.toWire("", pieces)
    }
    assert.equal(press("strike"), "\u001e\u001fbuy \u001ex\u001fmilk")
    assert.equal(press("underline"), "\u001e\u001fbuy \u001eu,x\u001fmilk")
    assert.equal(press("strike"), "\u001e\u001fbuy \u001eu\u001fmilk")
    assert.equal(press("underline"), "\u001e\u001fbuy milk")
})

test("pasted underlined and crossed-out text keeps its lines", () => {
    const pieces = rt.fromHtml("<html><body><p><u>a</u><s>b</s><del>c</del><a style='text-decoration:underline'>d</a></p></body></html>", "")
    assert.equal(rt.toWire("", pieces), "\u001eu\u001fa\u001ex\u001fbc\u001eu\u001fd")
})

test("a partly bold selection becomes all bold", () => {
    let pieces = rt.fromWire("\u001e\u001fab \u001eb\u001fcd\u001e\u001f ef").pieces
    const shown = rt.shownStyle(pieces, 3, 8)
    assert.equal(shown.b, false)
    pieces = rt.restyle(pieces, 3, 8, rt.changeFor("bold", null, shown))
    assert.equal(rt.toWire("", pieces), "\u001e\u001fab \u001eb\u001fcd ef")
})

test("typing style comes from the character before the cursor", () => {
    const pieces = rt.fromWire("\u001ei\u001fit\u001e\u001f\nx").pieces
    assert.equal(rt.styleAt(pieces, 2).i, true)
    assert.equal(rt.styleAt(pieces, 3).i, false)
    assert.equal(rt.styleAt(pieces, 0).i, true)
})

test("pasted HTML keeps its text and the formatting the note supports", () => {
    const html = "<html><body><h1 style='font-size:24pt'>Title</h1><ul><li><strong>one</strong></li><li><em>two</em> <a href='x'>link</a></li></ul><img src='x.png'/><table><tr><td>cell</td></tr></table></body></html>"
    const pieces = rt.fromHtml(html, "")
    assert.equal(rt.plainText(pieces), "Title\none\ntwo link\ncell")
    assert.equal(pieces[0].style.s, 32)
})

test("the wire's own characters never reach the program", () => {
    const wire = rt.toWire("", [{ text: "a\u001eb\u001fc", style: style({}) }])
    assert.deepEqual(rt.fromWire(wire).pieces, [{ text: "abc", style: style({}) }])
})

test("characters Qt treats as objects never reach the text box", () => {
    const wire = "\u001e\u001fmid\ufffcafter\ufdd0x"
    assert.deepEqual(rt.fromWire(rt.normalizeWire(wire)).pieces, [{ text: "midafterx", style: style({}) }])
})

test("the save check compares characters, not how Qt spells line breaks", () => {
    assert.ok(rt.samePlainText("a\u2029b\u00a0c", "a\nb c"))
    assert.ok(!rt.samePlainText("first para\u2029before bold mid\ufffcafter", "first para\nbefore bold"))
})

test("finds the characters to remove from the box, last first", () => {
    // Not U+FDD0: in the box it marks a table, and removing it deletes the table.
    assert.deepEqual(rt.objectPositions("a\ufffcb\ufdd0c\u001e"), [5, 1])
    assert.deepEqual(rt.objectPositions("plain text"), [])
    assert.equal(rt.normalizePlain("a\u2029b\u00a0c\ufffc"), "a\nb c")
})

test("a table's cell marks count as line breaks when the box is compared or saved as text", () => {
    assert.equal(rt.normalizePlain("end\ufdd0alpha\ufdd0beta\ufdd1"), "end\nalpha\nbeta\n")
})
