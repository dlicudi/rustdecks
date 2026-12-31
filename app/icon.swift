// Draw the three rows of deck keys at each Finder icon resolution.
import AppKit
for n in [16, 32, 128, 256, 512] {
    for scale in 1...2 {
        let size = n * scale
        let bitmap = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: size, pixelsHigh: size,
            bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
            colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0)!
        NSGraphicsContext.current = NSGraphicsContext(bitmapImageRep: bitmap)
        let factor = CGFloat(size) / 1024
        NSGraphicsContext.current!.cgContext.scaleBy(x: factor, y: factor)
        func box(_ x: Int, _ y: Int, _ width: Int, _ height: Int, _ radius: CGFloat, _ color: NSColor) {
            color.setFill()
            NSBezierPath(roundedRect: NSRect(x: x, y: y, width: width, height: height),
                         xRadius: radius, yRadius: radius).fill()
        }
        box(100, 100, 824, 824, 184, NSColor(white: 0.11, alpha: 1))
        let amber = NSColor(srgbRed: 1, green: 0.70, blue: 0.25, alpha: 1)
        for row in 0..<3 {
            for col in 0..<3 {
                let x = 199 + col * 218, y = 199 + row * 218
                box(x, y, 190, 190, 36, row == 2 ? amber : NSColor(white: 0.29, alpha: 1))
                if row == 1 && col != 1 {
                    box(x + 35, y + 90, 120, 35, 9, NSColor(srgbRed: 0.35, green: 0.94, blue: 0.62, alpha: 1))
                }
            }
        }
        NSGraphicsContext.current = nil
        let suffix = scale == 2 ? "@2x" : ""
        let url = URL(fileURLWithPath: CommandLine.arguments[1] + "/icon_\(n)x\(n)\(suffix).png")
        try bitmap.representation(using: .png, properties: [:])!.write(to: url)
    }
}
