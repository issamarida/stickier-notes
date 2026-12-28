// Runs tst_editing.qml against the real widget (package/contents/ui/main.qml), with no Plasma
// and no screen: node widget/tests/run-editing.mjs [test function …]
//
// main.qml only needs Plasma for its outer item, its settings and the engine that runs the
// `stickier-notes` program. A copy of it gets stand-ins for those three, and everything else (the
// text box, undo, the toolbar) is the widget as shipped, driven with real key presses.
// Needs Qt 6's qmltestrunner and Kirigami.
import { cpSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { spawnSync } from "node:child_process"
import { tmpdir } from "node:os"
import { dirname, join } from "node:path"
import { fileURLToPath } from "node:url"

const here = dirname(fileURLToPath(import.meta.url))
const repo = join(here, "../..")
const runner = [process.env.QMLTESTRUNNER, "/usr/lib/qt6/bin/qmltestrunner", "/usr/lib64/qt6/bin/qmltestrunner"]
    .find((path) => path && existsSync(path))
if (!runner) {
    console.error("Qt 6's qmltestrunner isn't installed (or set QMLTESTRUNNER to its path)")
    process.exit(1)
}

let qml = readFileSync(join(repo, "widget/package/contents/ui/main.qml"), "utf8")
// Every replacement must find its text, so a change to main.qml can't quietly skip one.
function swap(from, to) {
    const next = qml.replace(from, () => to)
    if (next === qml)
        throw new Error(`main.qml no longer has ${from}`)
    qml = next
}
swap(/import org\.kde\.plasma\.plasmoid\n/, "")
swap(/import org\.kde\.plasma\.core as PlasmaCore\n/, "")
swap(/import org\.kde\.plasma\.plasma5support as P5Support\n/, "")
swap(/ {4}Plasmoid\.backgroundHints: .*\n/, "")
swap(/PlasmoidItem \{\n {4}id: root\n/, `Item {
    id: root
    property Component fullRepresentation
    property int switchWidth
    property int switchHeight
    property var testPlasmoid: ({ id: 1, configuration: { notePath: "/note.md" } })
    property string disk: ""    // what the note's file holds, in the wire format
    property int version: 1     // changes with the file, like a fingerprint
    property bool gone: false   // whether the note is among the deleted ones
    property int reads: 0
    property alias box: loader.item
    Loader { id: loader; anchors.fill: parent; sourceComponent: root.fullRepresentation }
`)
swap(/Plasmoid\./g, "testPlasmoid.")
swap(/ {4}P5Support\.DataSource \{\n[\s\S]*?\n {4}\}\n/, `    QtObject {
        id: exec
        function connectSource(source) {
            Qt.callLater(() => {
                const done = root.pending[source]
                delete root.pending[source]
                if (source.includes(" restore ")) {
                    root.gone = false
                    done(0, "/note.md\\n", "")
                    return
                }
                if (source.includes(" read-styled ") && root.gone) {
                    root.reads += 1
                    done(3, "", "this note was deleted")
                    return
                }
                if (source.includes(" read-styled ")) {
                    done(0, "v" + root.version + " " + encodeURIComponent(root.disk), "")
                    return
                }
                root.disk = decodeURIComponent(/ '([^']*)' #/.exec(source)[1])
                root.version += 1
                done(0, "saved v" + root.version, "")
            })
        }
    }
`)
swap(/( {8}id: note\n)/, `        id: note
        property alias area: area
        property alias scroller: scroller
        property alias history: history
`)

const dir = mkdtempSync(join(tmpdir(), "stickier-notes-widget-"))
let status = 1
try {
    const ui = join(dir, "contents/ui")
    cpSync(join(repo, "widget/package/contents"), join(dir, "contents"), { recursive: true })
    cpSync(join(repo, "assets/fonts"), join(dir, "contents/fonts"), { recursive: true })
    writeFileSync(join(ui, "Widget.qml"), qml)
    rmSync(join(ui, "main.qml"))
    cpSync(join(here, "tst_editing.qml"), join(ui, "tst_editing.qml"))
    const only = process.argv.slice(2).map((name) => `editing::${name}`)
    const run = spawnSync(runner, ["-input", join(ui, "tst_editing.qml"), ...only], {
        stdio: "inherit",
        timeout: 120000,
        env: {
            ...process.env,
            HOME: dir,
            XDG_CONFIG_HOME: dir,
            XDG_CACHE_HOME: dir,
            XDG_DATA_HOME: dir,
            QT_QPA_PLATFORM: "offscreen",
            QT_QUICK_CONTROLS_STYLE: "Basic",
            QT_FORCE_STDERR_LOGGING: "1",
        },
    })
    status = run.status ?? 1
} finally {
    rmSync(dir, { recursive: true, force: true })
}
process.exit(status)
