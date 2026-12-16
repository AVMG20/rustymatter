// Renders assets/icon/AppIcon.png (1024 px). Run: swift scripts/make-icon.swift && scripts/make-icns.sh
import AppKit
let S: CGFloat = 1024
let img = NSImage(size: NSSize(width: S, height: S))
img.lockFocus()
let ctx = NSGraphicsContext.current!.cgContext
let inset: CGFloat = 100
let rect = CGRect(x: inset, y: inset, width: S - 2 * inset, height: S - 2 * inset)
let bg = CGPath(roundedRect: rect, cornerWidth: 185, cornerHeight: 185, transform: nil)
ctx.addPath(bg); ctx.setFillColor(NSColor(srgbRed: 0x19/255, green: 0x1c/255, blue: 0x20/255, alpha: 1).cgColor); ctx.fillPath()
ctx.addPath(bg); ctx.setStrokeColor(NSColor(srgbRed: 0x2e/255, green: 0x33/255, blue: 0x39/255, alpha: 1).cgColor); ctx.setLineWidth(6); ctx.strokePath()
// chat bubble
let b = CGRect(x: 262, y: 360, width: 500, height: 360)
let bubble = CGMutablePath()
bubble.addRoundedRect(in: b, cornerWidth: 90, cornerHeight: 90)
bubble.move(to: CGPoint(x: 350, y: 372)); bubble.addLine(to: CGPoint(x: 322, y: 262)); bubble.addLine(to: CGPoint(x: 470, y: 366)); bubble.closeSubpath()
ctx.addPath(bubble); ctx.setFillColor(NSColor(srgbRed: 0x4f/255, green: 0x8f/255, blue: 0xf7/255, alpha: 1).cgColor); ctx.fillPath()
// three "gear tooth" dots (rust nod) inside the bubble
ctx.setFillColor(NSColor(srgbRed: 0x13/255, green: 0x15/255, blue: 0x19/255, alpha: 1).cgColor)
for i in 0..<3 { ctx.fillEllipse(in: CGRect(x: 372 + CGFloat(i) * 110, y: 510, width: 60, height: 60)) }
img.unlockFocus()
let rep = NSBitmapImageRep(data: img.tiffRepresentation!)!
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: "assets/icon/AppIcon.png"))
