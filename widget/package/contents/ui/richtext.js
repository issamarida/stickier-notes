// Formatting for the widget's rich text box.
//
// Qt's text box holds the note as rich text and reports it as HTML. This file turns that HTML
// into pieces of text with one style each, applies the toolbar's changes to them, and turns
// pieces back into HTML for the box. `stickier-notes widget read|write` exchanges notes with the
// widget in the same pieces (the "wire" format, see src/format.rs) and keeps the file as
// Markdown, so the HTML never reaches the disk.
//
// A style is {b, i, u, x, s, c, h}: bold, italic, underlined, crossed out, size in pixels
// (0 = normal), text colour and highlight colour as "#rrggbb" ("" = none). A piece is {text, style}. Pieces are kept in the
// same canonical form as the Rust side: line breaks are plain, neighbours with equal styles are
// merged, so equal notes give equal wire strings.
//
// Plain JavaScript with no Qt calls, so tests/richtext.test.mjs runs it under Node.
.pragma library

var BASE_SIZE = 16
// The wire's own characters, and characters Qt's text box treats as objects or block
// breaks: a U+FFFC with no object makes Qt drop the text around it when it writes HTML.
var NEVER_SENT = /[\u001e\u001f\ufffc\ufdd0\ufdd1]/g
var PIECE = "\u001e"
var STYLE_END = "\u001f"

function plain() {
    return { b: false, i: false, u: false, x: false, s: 0, c: "", h: "" }
}

function sameStyle(x, y) {
    return x.b === y.b && x.i === y.i && x.u === y.u && x.x === y.x
        && x.s === y.s && x.c === y.c && x.h === y.h
}

function isPlain(s) {
    return sameStyle(s, plain())
}

function copyStyle(s) {
    return { b: s.b, i: s.i, u: s.u, x: s.x, s: s.s, c: s.c, h: s.h }
}

function normalizeStyle(s) {
    var out = copyStyle(s)
    if (out.s === BASE_SIZE || !(out.s > 0))
        out.s = 0
    else
        out.s = Math.max(6, Math.min(96, Math.round(out.s)))
    out.c = out.c ? out.c.toLowerCase() : ""
    out.h = out.h ? out.h.toLowerCase() : ""
    return out
}

function isBreak(ch) {
    return ch === "\n" || ch === "\r"
}

// Builds canonical pieces from a list of {text, style}, in any shape.
function canonical(list) {
    var out = []
    function add(text, style) {
        if (text === "")
            return
        var last = out.length ? out[out.length - 1] : null
        if (last && sameStyle(last.style, style))
            last.text += text
        else
            out.push({ text: text, style: style })
    }
    for (var k = 0; k < list.length; k++) {
        var style = normalizeStyle(list[k].style)
        var text = list[k].text.replace(NEVER_SENT, "")
        if (isPlain(style)) {
            add(text, style)
            continue
        }
        // Line breaks never carry a style.
        var from = 0
        for (var i = 0; i < text.length; i++) {
            if (isBreak(text[i])) {
                add(text.slice(from, i), style)
                add(text[i], plain())
                from = i + 1
            }
        }
        add(text.slice(from), style)
    }
    return out
}

function plainText(pieces) {
    var s = ""
    for (var k = 0; k < pieces.length; k++)
        s += pieces[k].text
    return s
}

// ---------------------------------------------------------------------------------------------
// Wire format: the note colour, then per piece U+001E, style tokens, U+001F, text.

function styleTokens(s) {
    var t = []
    if (s.b) t.push("b")
    if (s.i) t.push("i")
    if (s.u) t.push("u")
    if (s.x) t.push("x")
    if (s.s) t.push("s" + s.s)
    if (s.c) t.push("c" + s.c)
    if (s.h) t.push("h" + s.h)
    return t.join(",")
}

function toWire(color, pieces) {
    var out = color || ""
    var list = canonical(pieces)
    for (var k = 0; k < list.length; k++)
        out += PIECE + styleTokens(list[k].style) + STYLE_END + list[k].text
    return out
}

function fromWire(wire) {
    var parts = wire.split(PIECE)
    var color = parts[0]
    var pieces = []
    for (var k = 1; k < parts.length; k++) {
        var cut = parts[k].indexOf(STYLE_END)
        if (cut < 0)
            continue
        var style = plain()
        var tokens = parts[k].slice(0, cut).split(",")
        for (var t = 0; t < tokens.length; t++) {
            var tok = tokens[t]
            if (tok === "b") style.b = true
            else if (tok === "i") style.i = true
            else if (tok === "u") style.u = true
            else if (tok === "x") style.x = true
            else if (tok[0] === "s") style.s = parseInt(tok.slice(1), 10) || 0
            else if (tok[0] === "c") style.c = tok.slice(1)
            else if (tok[0] === "h") style.h = tok.slice(1)
        }
        pieces.push({ text: parts[k].slice(cut + 1), style: style })
    }
    return { color: color, pieces: canonical(pieces) }
}

// ---------------------------------------------------------------------------------------------
// Qt's HTML to pieces

var ENTITIES = { amp: "&", lt: "<", gt: ">", quot: "\"", apos: "'", nbsp: " " }

function decodeEntities(s) {
    return s.replace(/&(#x[0-9a-fA-F]+|#[0-9]+|[a-zA-Z]+);/g, function (m, e) {
        if (e[0] === "#") {
            var code = e[1] === "x" || e[1] === "X" ? parseInt(e.slice(2), 16) : parseInt(e.slice(1), 10)
            return isNaN(code) ? m : String.fromCodePoint(code)
        }
        return ENTITIES.hasOwnProperty(e) ? ENTITIES[e] : m
    })
}

function hexByte(n) {
    var h = Math.max(0, Math.min(255, Math.round(n))).toString(16)
    return h.length < 2 ? "0" + h : h
}

// "#rgb", "#rrggbb" or "rgb(a)(r, g, b[, a])" as "#rrggbb"; "" for none or transparent.
function parseColor(value) {
    // String(): QML hands a color property over as a color object, not a string.
    var v = String(value).trim().toLowerCase()
    var m = /^#([0-9a-f]{6})$/.exec(v)
    if (m)
        return "#" + m[1]
    m = /^#([0-9a-f])([0-9a-f])([0-9a-f])$/.exec(v)
    if (m)
        return "#" + m[1] + m[1] + m[2] + m[2] + m[3] + m[3]
    m = /^rgba?\(([^)]*)\)$/.exec(v)
    if (m) {
        var p = m[1].split(",").map(function (x) { return parseFloat(x) })
        if (p.length === 4 && p[3] === 0)
            return ""
        return "#" + hexByte(p[0]) + hexByte(p[1]) + hexByte(p[2])
    }
    return ""
}

// Applies a style="…" attribute (and the tag's own meaning) on top of `parent`.
function styleFor(tag, attrs, parent) {
    var s = copyStyle(parent)
    if (tag === "b" || tag === "strong")
        s.b = true
    if (tag === "i" || tag === "em")
        s.i = true
    if (tag === "u" || tag === "ins")
        s.u = true
    if (tag === "s" || tag === "del" || tag === "strike")
        s.x = true
    var m = /style\s*=\s*"([^"]*)"/i.exec(attrs) || /style\s*=\s*'([^']*)'/i.exec(attrs)
    if (!m)
        return s
    var decls = decodeEntities(m[1]).split(";")
    for (var k = 0; k < decls.length; k++) {
        var cut = decls[k].indexOf(":")
        if (cut < 0)
            continue
        var prop = decls[k].slice(0, cut).trim().toLowerCase()
        var value = decls[k].slice(cut + 1).trim().toLowerCase()
        if (prop === "font-weight")
            s.b = value === "bold" || value === "bolder" || parseInt(value, 10) >= 600
        else if (prop === "font-style")
            s.i = value === "italic" || value === "oblique"
        else if (prop === "text-decoration") {
            s.u = /\bunderline\b/.test(value)
            s.x = /\bline-through\b/.test(value)
        } else if (prop === "color")
            s.c = parseColor(value)
        else if (prop === "background-color")
            s.h = parseColor(value)
        else if (prop === "font-size") {
            var n = parseFloat(value)
            if (/pt$/.test(value))
                n = n * 96 / 72
            if (n > 0)
                s.s = Math.round(n)
        }
    }
    return s
}

var BLOCKS = { p: 1, li: 1, h1: 1, h2: 1, h3: 1, h4: 1, h5: 1, h6: 1, div: 1, pre: 1, tr: 1, blockquote: 1 }
var VOID = { br: 1, img: 1, hr: 1, meta: 1, input: 1, col: 1, link: 1 }

// Reads the HTML Qt's text box reports (or any HTML it was given) into canonical pieces.
// `baseColor` is the box's own text colour, which counts as no colour.
function fromHtml(html, baseColor) {
    var start = html.search(/<body[\s>]/i)
    var body = start < 0 ? html : html.slice(start)
    body = body.replace(/<!--[\s\S]*?-->/g, "")
    var out = []
    var stack = [{ tag: "", style: plain(), empty: false }]
    var blocks = 0
    var base = baseColor ? parseColor(baseColor) : ""
    var re = /<(\/?)([a-zA-Z0-9]+)([^>]*)>|([^<]+)/g
    var m
    while ((m = re.exec(body)) !== null) {
        var top = stack[stack.length - 1]
        if (m[4] !== undefined) {
            // Qt keeps a paragraph's source newlines as spaces under pre-wrap; it never emits
            // raw newlines inside text, so any here are layout of the HTML itself.
            var text = decodeEntities(m[4].replace(/[\r\n]/g, ""))
            if (text !== "" && stack.length > 1)
                out.push({ text: text.replace(/\u00a0/g, " "), style: top.style })
            continue
        }
        var closing = m[1] === "/"
        var tag = m[2].toLowerCase()
        var attrs = m[3]
        if (tag === "body") {
            if (!closing) {
                var bodyStyle = styleFor("span", attrs, plain())
                // The body's own size is the note's normal size, not a choice.
                bodyStyle.s = 0
                bodyStyle.b = false
                bodyStyle.i = false
                stack = [{ tag: "", style: plain(), empty: false }, { tag: "body", style: bodyStyle, empty: false }]
            }
            continue
        }
        if (closing) {
            for (var k = stack.length - 1; k > 1; k--) {
                if (stack[k].tag === tag) {
                    stack.length = k
                    break
                }
            }
            continue
        }
        if (tag === "br") {
            if (!top.empty)
                out.push({ text: "\n", style: plain() })
            continue
        }
        if (BLOCKS[tag]) {
            if (blocks > 0)
                out.push({ text: "\n", style: plain() })
            blocks += 1
        }
        if (VOID[tag] || /\/\s*$/.test(attrs))
            continue
        var style = styleFor(tag, attrs, top.style)
        var empty = top.empty || /-qt-paragraph-type\s*:\s*empty/i.test(attrs)
        stack.push({ tag: tag, style: style, empty: empty })
    }
    for (var n = 0; n < out.length; n++) {
        if (out[n].style.c === base)
            out[n].style = Object.assign(copyStyle(out[n].style), { c: "" })
    }
    return canonical(out)
}

// ---------------------------------------------------------------------------------------------
// Pieces to HTML for the box

function escapeHtml(s) {
    return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
}

function css(s) {
    var d = []
    if (s.b) d.push("font-weight:700")
    if (s.i) d.push("font-style:italic")
    if (s.u || s.x) d.push("text-decoration:" + (s.u ? "underline" : "") + (s.u && s.x ? " " : "") + (s.x ? "line-through" : ""))
    if (s.s) d.push("font-size:" + s.s + "px")
    if (s.c) d.push("color:" + s.c)
    if (s.h) d.push("background-color:" + s.h)
    return d.join("; ")
}

var PARA = "<p style=\"margin:0; white-space:pre-wrap\">"
// Qt drops an empty paragraph unless it is marked the way Qt itself writes one.
var EMPTY_PARA = "<p style=\"-qt-paragraph-type:empty; margin:0\"><br /></p>"

function toHtml(pieces) {
    var lines = [""]
    for (var k = 0; k < pieces.length; k++) {
        var parts = pieces[k].text.replace(/\r\n?/g, "\n").split("\n")
        for (var j = 0; j < parts.length; j++) {
            if (j > 0)
                lines.push("")
            if (parts[j] === "")
                continue
            var text = escapeHtml(parts[j])
            lines[lines.length - 1] += isPlain(pieces[k].style) ? text : "<span style=\"" + css(pieces[k].style) + "\">" + text + "</span>"
        }
    }
    var html = "<html><body>"
    for (var n = 0; n < lines.length; n++)
        html += lines[n] === "" ? EMPTY_PARA : PARA + lines[n] + "</p>"
    return html + "</body></html>"
}

// ---------------------------------------------------------------------------------------------
// Editing

// Splits pieces so that `at` falls between two of them.
function cutAt(pieces, at) {
    var out = []
    var pos = 0
    for (var k = 0; k < pieces.length; k++) {
        var p = pieces[k]
        var end = pos + p.text.length
        if (at > pos && at < end) {
            out.push({ text: p.text.slice(0, at - pos), style: p.style })
            out.push({ text: p.text.slice(at - pos), style: p.style })
        } else {
            out.push(p)
        }
        pos = end
    }
    return out
}

// Applies `change` (a function from style to style) to the text between `from` and `to`.
function restyle(pieces, from, to, change) {
    var list = cutAt(cutAt(pieces, from), to)
    var pos = 0
    var out = []
    for (var k = 0; k < list.length; k++) {
        var p = list[k]
        var end = pos + p.text.length
        var inside = pos >= from && end <= to
        out.push({ text: p.text, style: inside ? change(copyStyle(p.style)) : p.style })
        pos = end
    }
    return canonical(out)
}

// The styles of the text between `from` and `to`, line breaks left out.
function stylesIn(pieces, from, to) {
    var out = []
    var pos = 0
    for (var k = 0; k < pieces.length; k++) {
        var p = pieces[k]
        var end = pos + p.text.length
        if (end > from && pos < to && !/^[\r\n]+$/.test(p.text))
            out.push(p.style)
        pos = end
    }
    return out
}

// The style typing at `at` would give: the character before it, or after it at a line start.
function styleAt(pieces, at) {
    var text = plainText(pieces)
    var i = at > 0 && !isBreak(text[at - 1]) ? at - 1 : at
    if (i >= text.length || isBreak(text[i]))
        return plain()
    var s = stylesIn(pieces, i, i + 1)
    return s.length ? copyStyle(s[0]) : plain()
}

// What the toolbar shows for a selection: bold, italic, underlined and crossed out only when all
// of it is.
function shownStyle(pieces, from, to) {
    if (from >= to)
        return styleAt(pieces, from)
    var styles = stylesIn(pieces, from, to)
    if (!styles.length)
        return styleAt(pieces, from)
    var s = copyStyle(styles[0])
    s.b = styles.every(function (x) { return x.b })
    s.i = styles.every(function (x) { return x.i })
    s.u = styles.every(function (x) { return x.u })
    s.x = styles.every(function (x) { return x.x })
    return s
}

// A toolbar action as a change to a style. `shown` is what the toolbar showed, so bold, italic
// and the two lines turn off when all of the selection had them.
function changeFor(kind, value, shown) {
    return function (s) {
        if (kind === "bold") s.b = !shown.b
        else if (kind === "italic") s.i = !shown.i
        else if (kind === "underline") s.u = !shown.u
        else if (kind === "strike") s.x = !shown.x
        else if (kind === "size") s.s = value || 0
        else if (kind === "color") s.c = value || ""
        else if (kind === "highlight") s.h = value || ""
        return normalizeStyle(s)
    }
}

// The note as read from disk, in the form the text box gives back: one kind of line break and
// plain spaces, so opening a note never counts as an edit.
function normalizeWire(wire) {
    var note = fromWire(wire)
    var pieces = note.pieces.map(function (p) {
        return {
            text: p.text.replace(/\r\n/g, "\n").replace(/[\r\u2028\u2029]/g, "\n").replace(/\u00a0/g, " ").replace(NEVER_SENT, ""),
            style: p.style
        }
    })
    return toWire(note.color, pieces)
}

// Whether the box's plain text (from getText) and the pieces' text are the same characters,
// allowing for what the note normalises (Qt's paragraph separators, NBSP, NEVER_SENT).
function samePlainText(shown, saved) {
    return normalizePlain(shown) === normalizePlain(saved)
}

// Plain text as a note stores it: "\n" for every line break (Qt's paragraph separators and
// table cell marks too), a space for NBSP, and nothing from NEVER_SENT.
function normalizePlain(text) {
    // U+FDD0 and U+FDD1 are where Qt's text box starts and ends a table's cells.
    return text.replace(/\r\n/g, "\n").replace(/[\r\u2028\u2029\ufdd0\ufdd1]/g, "\n").replace(/\u00a0/g, " ").replace(NEVER_SENT, "")
}

// Characters to take out of the text box itself: U+FFFC with no object behind it makes Qt
// drop the words around it when it writes HTML, and the wire's own characters. Not U+FDD0 and
// U+FDD1: in the box those mark a pasted table, and removing them deletes it.
var REMOVE_FROM_BOX = /[\ufffc\u001e\u001f]/

// Positions of those characters, last first.
function objectPositions(text) {
    var out = []
    if (!REMOVE_FROM_BOX.test(text))
        return out
    for (var i = text.length - 1; i >= 0; i--) {
        if (REMOVE_FROM_BOX.test(text[i]))
            out.push(i)
    }
    return out
}

// The note colour at the start of a wire string ("" for the default).
function wireColor(wire) {
    var cut = wire.indexOf(PIECE)
    return cut < 0 ? wire : wire.slice(0, cut)
}

// The same note with another colour.
function withColor(wire, color) {
    var cut = wire.indexOf(PIECE)
    return (color || "") + (cut < 0 ? "" : wire.slice(cut))
}
