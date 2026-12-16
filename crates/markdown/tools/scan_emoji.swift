// Lists the emoji of src/emoji/data.rs (and their skin tone variants) that CoreText can't draw
// as one emoji: a LastResort (missing glyph) run, glyph 0, or a non-emoji font. Pairs/kisses
// drawn as two layered Apple Color Emoji glyphs are fine and are not reported.
//   swiftc -O tools/scan_emoji.swift -o /tmp/scan_emoji && /tmp/scan_emoji src/emoji/data.rs
import CoreText
import Foundation

let source = try! String(contentsOfFile: CommandLine.arguments[1], encoding: .utf8)
let entry = try! NSRegularExpression(pattern: #"name: "([^"]+)",\s*aliases: &\[[^\]]*\],\s*unicode: "([^"]*)",\s*category: [^,]+,\s*skin_tones: (true|false)"#)
let escape = try! NSRegularExpression(pattern: #"\\u\{([0-9a-fA-F]+)\}"#)
let font = CTFontCreateWithName("Helvetica" as CFString, 20, nil)
let tones: [Unicode.Scalar] = [0x1F3FB, 0x1F3FC, 0x1F3FD, 0x1F3FE, 0x1F3FF].map { Unicode.Scalar($0)! }

/// The Rust string literal's text: `\u{…}` escapes and literal characters ("#\u{fe0f}\u{20e3}").
func decode(_ s: String) -> String {
    var out = ""
    let ns = s as NSString
    var at = 0
    for m in escape.matches(in: s, range: NSRange(location: 0, length: ns.length)) {
        out += ns.substring(with: NSRange(location: at, length: m.range.location - at))
        out.unicodeScalars.append(Unicode.Scalar(UInt32(ns.substring(with: m.range(at: 1)), radix: 16)!)!)
        at = m.range.location + m.range.length
    }
    return out + ns.substring(from: at)
}

func problem(_ s: String) -> String? {
    let attr = NSAttributedString(string: s, attributes: [NSAttributedString.Key(kCTFontAttributeName as String): font])
    let line = CTLineCreateWithAttributedString(attr)
    let width = CTLineGetTypographicBounds(line, nil, nil, nil)
    for run in CTLineGetGlyphRuns(line) as! [CTRun] {
        let attrs = CTRunGetAttributes(run) as NSDictionary
        let name = CTFontCopyPostScriptName(attrs[kCTFontAttributeName as String] as! CTFont) as String
        let n = CTRunGetGlyphCount(run)
        var glyphs = [CGGlyph](repeating: 0, count: n)
        CTRunGetGlyphs(run, CFRange(location: 0, length: n), &glyphs)
        if name != "AppleColorEmoji" || glyphs.contains(0) { return "font \(name), glyphs \(glyphs)" }
    }
    return width > 30 ? "drawn as several emoji (width \(width))" : nil
}

let ns = source as NSString
for m in entry.matches(in: source, range: NSRange(location: 0, length: ns.length)) {
    let name = ns.substring(with: m.range(at: 1))
    let text = decode(ns.substring(with: m.range(at: 2)))
    var variants = [(name, text)]
    if ns.substring(with: m.range(at: 3)) == "true" {
        for (i, tone) in tones.enumerated() {
            var scalars = Array(text.unicodeScalars)
            let first = scalars.removeFirst()
            if scalars.first == "\u{FE0F}" { scalars.removeFirst() }
            var v = String.UnicodeScalarView([first, tone])
            v.append(contentsOf: scalars)
            variants.append(("\(name) tone \(i + 1)", String(v)))
        }
    }
    for (label, s) in variants {
        if let why = problem(s) { print("\(label)\t\(why)") }
    }
}
