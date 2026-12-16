// Generates the demo team's pictures: avatars (initials on a coloured tile), a drawn "photo" and an
// animated GIF. Everything is drawn here, so no real people or third-party images end up in screenshots.
//   swift scripts/demo-assets.swift <out-dir> <user:Initials:RRGGBB>...
import AppKit
import ImageIO
import UniformTypeIdentifiers

func hex(_ s: String) -> NSColor {
    let v = UInt32(s, radix: 16) ?? 0x4f8ff7
    return NSColor(srgbRed: CGFloat((v >> 16) & 0xff) / 255, green: CGFloat((v >> 8) & 0xff) / 255, blue: CGFloat(v & 0xff) / 255, alpha: 1)
}

func render(_ w: Int, _ h: Int, _ draw: (CGContext) -> Void) -> CGImage {
    let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0,
                        space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: false)
    draw(ctx)
    NSGraphicsContext.restoreGraphicsState()
    return ctx.makeImage()!
}

func write(_ images: [CGImage], to path: String, type: UTType, delay: Double = 0) {
    let dest = CGImageDestinationCreateWithURL(URL(fileURLWithPath: path) as CFURL, type.identifier as CFString, images.count, nil)!
    if images.count > 1 {
        CGImageDestinationSetProperties(dest, [kCGImagePropertyGIFDictionary: [kCGImagePropertyGIFLoopCount: 0]] as CFDictionary)
    }
    for img in images {
        let props = images.count > 1 ? [kCGImagePropertyGIFDictionary: [kCGImagePropertyGIFDelayTime: delay]] as CFDictionary : nil
        CGImageDestinationAddImage(dest, img, props)
    }
    CGImageDestinationFinalize(dest)
}

func text(_ s: String, size: CGFloat, weight: NSFont.Weight, color: NSColor, center: CGPoint) {
    let attrs: [NSAttributedString.Key: Any] = [.font: NSFont.systemFont(ofSize: size, weight: weight), .foregroundColor: color]
    let str = NSAttributedString(string: s, attributes: attrs)
    let b = str.size()
    str.draw(at: CGPoint(x: center.x - b.width / 2, y: center.y - b.height / 2))
}

let args = CommandLine.arguments
let out = args[1]
try? FileManager.default.createDirectory(atPath: out, withIntermediateDirectories: true)

// Avatars: flat colour, two soft circles, white initials.
for spec in args.dropFirst(2) {
    let p = spec.split(separator: ":").map(String.init)
    let (user, initials, col) = (p[0], p[1], hex(p[2]))
    let img = render(256, 256) { ctx in
        col.setFill(); ctx.fill(CGRect(x: 0, y: 0, width: 256, height: 256))
        NSColor(white: 1, alpha: 0.10).setFill()
        ctx.fillEllipse(in: CGRect(x: 130, y: 120, width: 200, height: 200))
        NSColor(white: 0, alpha: 0.10).setFill()
        ctx.fillEllipse(in: CGRect(x: -80, y: -90, width: 220, height: 220))
        text(initials, size: 104, weight: .semibold, color: .white, center: CGPoint(x: 128, y: 128))
    }
    write([img], to: "\(out)/\(user).png", type: .png)
}

// "Photo": a drawn coastline at dusk, 1200x800.
let photo = render(1200, 800) { ctx in
    let sky = CGGradient(colorsSpace: nil, colors: [hex("f6b26b").cgColor, hex("c46a8f").cgColor, hex("3c4a7a").cgColor] as CFArray, locations: [0, 0.45, 1])!
    ctx.drawLinearGradient(sky, start: CGPoint(x: 0, y: 330), end: CGPoint(x: 0, y: 800), options: [])
    hex("ffe2a8").setFill(); ctx.fillEllipse(in: CGRect(x: 760, y: 360, width: 120, height: 120))
    func hills(_ y: CGFloat, _ amp: CGFloat, _ c: String, _ phase: CGFloat) {
        let path = CGMutablePath(); path.move(to: CGPoint(x: 0, y: 0))
        for x in stride(from: 0, through: 1200, by: 10) {
            let xf = CGFloat(x)
            path.addLine(to: CGPoint(x: xf, y: y + amp * sin(xf / 140 + phase) + amp * 0.5 * sin(xf / 53 + phase * 2)))
        }
        path.addLine(to: CGPoint(x: 1200, y: 0)); path.closeSubpath()
        hex(c).setFill(); ctx.addPath(path); ctx.fillPath()
    }
    hills(420, 40, "5b4b7a", 0.3)
    hills(360, 30, "3b3f66", 1.7)
    let sea = CGGradient(colorsSpace: nil, colors: [hex("2b3a63").cgColor, hex("16203d").cgColor] as CFArray, locations: [0, 1])!
    ctx.saveGState(); ctx.clip(to: CGRect(x: 0, y: 0, width: 1200, height: 330))
    ctx.drawLinearGradient(sea, start: CGPoint(x: 0, y: 330), end: CGPoint(x: 0, y: 0), options: [])
    ctx.restoreGState()
    hex("ffd9a0").withAlphaComponent(0.35).setFill()
    for i in 0..<9 {
        let w = CGFloat(140 - i * 13)
        ctx.fill(CGRect(x: 820 - w / 2, y: CGFloat(310 - i * 30), width: w, height: 5))
    }
}
write([photo], to: "\(out)/coast.png", type: .png)

// Animated GIF: a rocket that lifts off, 480x270, 24 frames.
var frames: [CGImage] = []
for f in 0..<24 {
    let t = CGFloat(f) / 23
    frames.append(render(480, 270) { ctx in
        hex("1d2330").setFill(); ctx.fill(CGRect(x: 0, y: 0, width: 480, height: 270))
        NSColor(white: 1, alpha: 0.5).setFill()
        for i in 0..<30 {
            let x = CGFloat((i * 97) % 480), y = CGFloat((i * 53 + Int(t * 400)) % 270)
            ctx.fill(CGRect(x: x, y: 270 - y, width: 2, height: 2))
        }
        let y = 50 + t * 60  // stays in frame, so any frame works as a still
        hex("e5534b").setFill(); ctx.fillEllipse(in: CGRect(x: 225, y: y - 30 - CGFloat(f % 3) * 6, width: 30, height: 40))
        hex("f6b26b").setFill(); ctx.fillEllipse(in: CGRect(x: 231, y: y - 18, width: 18, height: 26))
        hex("dee0e2").setFill(); ctx.fill(CGRect(x: 225, y: y, width: 30, height: 70))
        let nose = CGMutablePath(); nose.move(to: CGPoint(x: 225, y: y + 70)); nose.addLine(to: CGPoint(x: 240, y: y + 100)); nose.addLine(to: CGPoint(x: 255, y: y + 70)); nose.closeSubpath()
        hex("4f8ff7").setFill(); ctx.addPath(nose); ctx.fillPath()
        hex("4f8ff7").setFill(); ctx.fillEllipse(in: CGRect(x: 232, y: y + 38, width: 16, height: 16))
        text("ship it!", size: 34, weight: .bold, color: hex("f6b26b"), center: CGPoint(x: 110, y: 60))
    })
}
write(frames, to: "\(out)/ship-it.gif", type: .gif, delay: 0.06)
print("assets in \(out)")
