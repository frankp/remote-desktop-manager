// Draws the app icon: a monitor on a dark rounded square, in the app's neutral dark look.
// usage: swift packaging/icon/make-icon.swift packaging/icon/icon-1024.png
import AppKit

let size: CGFloat = 1024
let out = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "icon-1024.png"
let space = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(data: nil, width: Int(size), height: Int(size), bitsPerComponent: 8,
                    bytesPerRow: 0, space: space,
                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!

func rgb(_ hex: UInt32, _ alpha: CGFloat = 1) -> CGColor {
    CGColor(srgbRed: CGFloat((hex >> 16) & 0xff) / 255, green: CGFloat((hex >> 8) & 0xff) / 255,
            blue: CGFloat(hex & 0xff) / 255, alpha: alpha)
}

// macOS icon grid: an 824-point rounded square centred on the 1024 canvas.
let plate = CGRect(x: 100, y: 100, width: 824, height: 824)
let platePath = CGPath(roundedRect: plate, cornerWidth: 185, cornerHeight: 185, transform: nil)
ctx.saveGState()
ctx.setShadow(offset: CGSize(width: 0, height: -12), blur: 28, color: rgb(0x000000, 0.35))
ctx.addPath(platePath)
ctx.setFillColor(rgb(0x161a22))
ctx.fillPath()
ctx.restoreGState()
ctx.saveGState()
ctx.addPath(platePath)
ctx.clip()
let plateGradient = CGGradient(colorsSpace: space, colors: [rgb(0x262c38), rgb(0x12151b)] as CFArray,
                               locations: [0, 1])!
ctx.drawLinearGradient(plateGradient, start: CGPoint(x: 0, y: 924), end: CGPoint(x: 0, y: 100), options: [])
ctx.restoreGState()
ctx.addPath(platePath)
ctx.setStrokeColor(rgb(0xffffff, 0.08))
ctx.setLineWidth(4)
ctx.strokePath()

// Monitor: bezel, screen, stand.
let bezel = CGRect(x: 232, y: 372, width: 560, height: 380)
ctx.addPath(CGPath(roundedRect: bezel, cornerWidth: 44, cornerHeight: 44, transform: nil))
ctx.setFillColor(rgb(0xd9dde5))
ctx.fillPath()
let screen = bezel.insetBy(dx: 30, dy: 30)
ctx.saveGState()
ctx.addPath(CGPath(roundedRect: screen, cornerWidth: 18, cornerHeight: 18, transform: nil))
ctx.clip()
let screenGradient = CGGradient(colorsSpace: space, colors: [rgb(0x4f8ff7), rgb(0x2559d6)] as CFArray,
                                locations: [0, 1])!
ctx.drawLinearGradient(screenGradient, start: CGPoint(x: screen.minX, y: screen.maxY),
                       end: CGPoint(x: screen.maxX, y: screen.minY), options: [])
// A remote window on the screen.
let window = CGRect(x: screen.minX + 70, y: screen.minY + 60, width: 260, height: 170)
ctx.addPath(CGPath(roundedRect: window, cornerWidth: 12, cornerHeight: 12, transform: nil))
ctx.setFillColor(rgb(0xffffff, 0.92))
ctx.fillPath()
ctx.addPath(CGPath(roundedRect: CGRect(x: window.minX, y: window.maxY - 34, width: window.width, height: 34),
                   cornerWidth: 12, cornerHeight: 12, transform: nil))
ctx.setFillColor(rgb(0xc9d6f5))
ctx.fillPath()
ctx.restoreGState()
// Stand.
ctx.setFillColor(rgb(0xb5bcc8))
ctx.fill(CGRect(x: 472, y: 300, width: 80, height: 72))
ctx.addPath(CGPath(roundedRect: CGRect(x: 382, y: 270, width: 260, height: 40), cornerWidth: 20,
                   cornerHeight: 20, transform: nil))
ctx.setFillColor(rgb(0xd9dde5))
ctx.fillPath()

let image = ctx.makeImage()!
let rep = NSBitmapImageRep(cgImage: image)
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: out))
print("wrote \(out)")
