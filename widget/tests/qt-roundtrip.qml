// Checks that notes survive Qt's rich text box unchanged: pieces -> HTML -> the box -> HTML Qt
// reports -> pieces. Run headless:
//   QT_QPA_PLATFORM=offscreen QT_FORCE_STDERR_LOGGING=1 qml6 widget/tests/qt-roundtrip.qml
// It prints one line per case and exits 0 when all pass.
import QtQuick
import QtQuick.Controls
import "../package/contents/ui/richtext.js" as RT

ApplicationWindow {
    width: 300
    height: 300
    visible: true

    TextArea {
        id: area
        textFormat: TextEdit.RichText
        font.pixelSize: 16
        color: "#202020"
    }

    readonly property var cases: [
        "\u001e\u001fplain",
        "#d3ecff\u001e\u001fplain \u001eb\u001fbold\u001e\u001f\n\u001ei,s20,c#c62828,h#ffd54f\u001fx",
        "\u001e\u001f  two  spaces\ttab \u001e\u001f\n\n\nafter blank lines\n",
        "\u001e\u001f<b>not bold</b> & \"quotes\" 'single'",
        "\u001eh#ffd54f\u001f  highlighted spaces  \u001e\u001f\n\u001es13\u001fsmall\u001e\u001f \u001es26\u001fhuge",
        "\u001e\u001fمرحبا 🙂 ünïcödé",
        "\u001eu\u001funder\u001ex\u001fout\u001eb,u,x\u001fboth\u001e\u001f plain",
        "\u001ec#1565c0\u001fblue\u001e\u001f\n\u001ec#1565c0\u001fstill blue",
        "",
        "\u001e\u001f\n",
    ]

    Component.onCompleted: {
        let failed = 0
        for (const wire of cases) {
            const note = RT.fromWire(wire)
            area.text = RT.toHtml(note.pieces)
            const back = RT.toWire(note.color, RT.fromHtml(area.text, area.color))
            const want = RT.toWire(note.color, note.pieces)
            const ok = back === want
            if (!ok)
                failed += 1
            console.log((ok ? "PASS " : "FAIL ") + JSON.stringify(want) + (ok ? "" : " came back as " + JSON.stringify(back)))
            // Plain text positions must match the pieces' text, so selections line up.
            const plain = area.getText(0, area.length).replace(/\u2029|\u2028/g, "\n")
            if (plain !== RT.plainText(note.pieces)) {
                failed += 1
                console.log("FAIL positions " + JSON.stringify(plain))
            }
        }
        Qt.exit(failed ? 1 : 0)
    }
}
