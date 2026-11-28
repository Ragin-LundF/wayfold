// Helper for scripts/screenshots.sh, compiled by it with swiftc.
//   screenshot-tool window-id <pid>                 CGWindowID of the largest normal window of <pid>
//   screenshot-tool photo <out.jpg> <w> <h> <seed>  synthetic landscape "photo" (sky, sun, hills)
// Reading window ids and bounds needs no Screen Recording permission (window titles would).

import CoreGraphics
import Foundation
import ImageIO

func fail(_ message: String) -> Never {
    FileHandle.standardError.write((message + "\n").data(using: .utf8)!)
    exit(2)
}

func windowId(pid: Int) -> Int? {
    let options: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
    let windows = CGWindowListCopyWindowInfo(options, kCGNullWindowID) as? [[String: Any]] ?? []
    func area(_ window: [String: Any]) -> CGFloat {
        guard let dict = window[kCGWindowBounds as String] as? NSDictionary,
              let rect = CGRect(dictionaryRepresentation: dict) else { return 0 }
        return rect.width * rect.height
    }
    return windows
        .filter { ($0[kCGWindowOwnerPID as String] as? Int) == pid && ($0[kCGWindowLayer as String] as? Int) == 0 }
        .max { area($0) < area($1) }?[kCGWindowNumber as String] as? Int
}

/// Small deterministic generator, so the demo photos are the same on every run.
struct Rng {
    var state: UInt64
    mutating func next() -> CGFloat {
        state = state &* 6364136223846793005 &+ 1442695040888963407
        return CGFloat(state >> 33) / CGFloat(1 << 31)
    }
}

func color(_ r: CGFloat, _ g: CGFloat, _ b: CGFloat) -> CGColor {
    CGColor(red: r, green: g, blue: b, alpha: 1)
}

func photo(out: String, width: Int, height: Int, seed: UInt64) {
    var rng = Rng(state: seed &* 7919 &+ 17)
    guard let ctx = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
                              space: CGColorSpaceCreateDeviceRGB(),
                              bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue) else { fail("no bitmap context") }
    let (w, h) = (CGFloat(width), CGFloat(height))
    let warm = rng.next()
    let sky = CGGradient(colorsSpace: nil, colors: [
        color(0.95, 0.55 + 0.3 * warm, 0.35 + 0.2 * warm),
        color(0.25 + 0.2 * warm, 0.45, 0.75 + 0.2 * rng.next()),
    ] as CFArray, locations: [0, 1])!
    ctx.drawLinearGradient(sky, start: CGPoint(x: 0, y: h * 0.35), end: CGPoint(x: 0, y: h), options: [])
    ctx.setFillColor(color(1, 0.92, 0.7))
    let sun = h * (0.06 + 0.05 * rng.next())
    ctx.fillEllipse(in: CGRect(x: w * (0.15 + 0.7 * rng.next()), y: h * (0.55 + 0.25 * rng.next()), width: sun * 2, height: sun * 2))
    for layer in 0..<4 {
        let depth = CGFloat(layer) / 3
        ctx.setFillColor(color(0.15 + 0.25 * (1 - depth) * warm, 0.3 + 0.25 * (1 - depth), 0.3 + 0.3 * (1 - depth)))
        let base = h * (0.55 - 0.13 * CGFloat(layer))
        ctx.move(to: CGPoint(x: 0, y: 0))
        ctx.addLine(to: CGPoint(x: 0, y: base))
        var x: CGFloat = 0
        while x < w {
            let step = w * (0.08 + 0.1 * rng.next())
            ctx.addQuadCurve(to: CGPoint(x: x + step, y: base + h * 0.12 * (rng.next() - 0.4)),
                             control: CGPoint(x: x + step / 2, y: base + h * 0.18 * rng.next()))
            x += step
        }
        ctx.addLine(to: CGPoint(x: w, y: 0))
        ctx.closePath()
        ctx.fillPath()
    }
    guard let image = ctx.makeImage(),
          let dest = CGImageDestinationCreateWithURL(URL(fileURLWithPath: out) as CFURL, "public.jpeg" as CFString, 1, nil) else {
        fail("cannot write \(out)")
    }
    CGImageDestinationAddImage(dest, image, [kCGImageDestinationLossyCompressionQuality: 0.85] as CFDictionary)
    if !CGImageDestinationFinalize(dest) { fail("cannot write \(out)") }
}

let args = CommandLine.arguments
switch args.dropFirst().first {
case "window-id":
    guard args.count == 3, let pid = Int(args[2]) else { fail("usage: screenshot-tool window-id <pid>") }
    guard let id = windowId(pid: pid) else { exit(1) }
    print(id)
case "photo":
    guard args.count == 6, let w = Int(args[3]), let h = Int(args[4]), let seed = UInt64(args[5]) else {
        fail("usage: screenshot-tool photo <out.jpg> <width> <height> <seed>")
    }
    photo(out: args[2], width: w, height: h, seed: seed)
default:
    fail("usage: screenshot-tool window-id <pid> | photo <out.jpg> <width> <height> <seed>")
}
