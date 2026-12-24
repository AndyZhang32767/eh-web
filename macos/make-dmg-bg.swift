#!/usr/bin/env swift
import AppKit
import CoreGraphics
import Foundation

let outputPath = CommandLine.arguments.count > 1 ? CommandLine.arguments[1] : "macos/dmg-background.png"
let width = 660
let height = 400
let scale = 2
let pxW = width * scale
let pxH = height * scale

guard let rep = NSBitmapImageRep(
    bitmapDataPlanes: nil,
    pixelsWide: pxW,
    pixelsHigh: pxH,
    bitsPerSample: 8,
    samplesPerPixel: 4,
    hasAlpha: true,
    isPlanar: false,
    colorSpaceName: .deviceRGB,
    bytesPerRow: 0,
    bitsPerPixel: 0
) else {
    fputs("Failed to create bitmap\n", stderr)
    exit(1)
}
rep.size = NSSize(width: width, height: height)

NSGraphicsContext.saveGraphicsState()
guard let nsCtx = NSGraphicsContext(bitmapImageRep: rep) else {
    fputs("Failed to create graphics context\n", stderr)
    exit(1)
}
NSGraphicsContext.current = nsCtx
let ctx = nsCtx.cgContext
ctx.setShouldAntialias(true)
ctx.setAllowsAntialiasing(true)

// Sleek dark macOS installer gradient matching EH Web's modern-dark theme (#1f2026 -> #15161c)
let colorSpace = CGColorSpaceCreateDeviceRGB()
let bgColors = [
    CGColor(red: 0.145, green: 0.153, blue: 0.184, alpha: 1.0),
    CGColor(red: 0.098, green: 0.102, blue: 0.125, alpha: 1.0)
] as CFArray
if let gradient = CGGradient(colorsSpace: colorSpace, colors: bgColors, locations: [0.0, 1.0]) {
    ctx.drawLinearGradient(
        gradient,
        start: CGPoint(x: 0, y: CGFloat(height)),
        end: CGPoint(x: 0, y: 0),
        options: []
    )
}

// Soft frosted cards behind EH Web.app (180, 195 in Finder top-down => y = 400 - 195 = 205 in bottom-up)
// and Applications (480, 195 => y = 205)
let cardY: CGFloat = 205
func drawCard(centerX: CGFloat) {
    let rect = CGRect(x: centerX - 76, y: cardY - 82, width: 152, height: 164)
    let path = CGPath(roundedRect: rect, cornerWidth: 22, cornerHeight: 22, transform: nil)
    ctx.saveGState()
    ctx.setFillColor(CGColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 0.06))
    ctx.addPath(path)
    ctx.fillPath()
    ctx.setStrokeColor(CGColor(red: 1.0, green: 1.0, blue: 1.0, alpha: 0.14))
    ctx.setLineWidth(1.2)
    ctx.addPath(path)
    ctx.strokePath()
    ctx.restoreGState()
}
drawCard(centerX: 180)
drawCard(centerX: 480)

// Prominent modern arrow from EH Web.app (left) to Applications (right)
let arrowY: CGFloat = 205
let startX: CGFloat = 276
let endX: CGFloat = 382

ctx.saveGState()
ctx.setLineCap(.round)
ctx.setLineJoin(.round)

ctx.setShadow(offset: CGSize(width: 0, height: 0), blur: 10, color: CGColor(red: 0.38, green: 0.58, blue: 1.0, alpha: 0.45))

// Shaft
ctx.setStrokeColor(CGColor(red: 0.42, green: 0.64, blue: 1.0, alpha: 0.98))
ctx.setLineWidth(6.0)
ctx.move(to: CGPoint(x: startX, y: arrowY))
ctx.addLine(to: CGPoint(x: endX - 6, y: arrowY))
ctx.strokePath()

// Arrowhead
ctx.move(to: CGPoint(x: endX - 24, y: arrowY + 16))
ctx.addLine(to: CGPoint(x: endX, y: arrowY))
ctx.addLine(to: CGPoint(x: endX - 24, y: arrowY - 16))
ctx.strokePath()
ctx.restoreGState()

// Title at top & instruction at bottom
let titleStyle = NSMutableParagraphStyle()
titleStyle.alignment = .center
let titleAttrs: [NSAttributedString.Key: Any] = [
    .font: NSFont.systemFont(ofSize: 20, weight: .semibold),
    .foregroundColor: NSColor(calibratedRed: 0.95, green: 0.96, blue: 0.98, alpha: 0.95),
    .paragraphStyle: titleStyle
]
NSAttributedString(string: "安装 EH Web", attributes: titleAttrs)
    .draw(in: CGRect(x: 0, y: 334, width: width, height: 32))

let hintAttrs: [NSAttributedString.Key: Any] = [
    .font: NSFont.systemFont(ofSize: 13, weight: .regular),
    .foregroundColor: NSColor(calibratedRed: 0.72, green: 0.75, blue: 0.82, alpha: 0.9),
    .paragraphStyle: titleStyle
]
NSAttributedString(string: "将 EH Web.app 拖动到 Applications 文件夹即可安装", attributes: hintAttrs)
    .draw(in: CGRect(x: 0, y: 42, width: width, height: 24))

NSGraphicsContext.restoreGraphicsState()

guard let pngData = rep.representation(using: .png, properties: [:]) else {
    fputs("Failed to encode PNG\n", stderr)
    exit(1)
}
let outURL = URL(fileURLWithPath: outputPath)
try pngData.write(to: outURL)
print(outURL.path)
