// Draws grid's app icon: `swift scripts/app-icon.swift assets/grid.icns` (`make icon`), or a single
// 1024 px PNG to look at, if the path ends in .png. A table in glass on a blue tile, in the style of
// Runbar's icon: each cell is a slab of glass with its own thickness and shadow, the header a
// little brighter, and the active cell lit. Every size is drawn from the shapes, not scaled down
// from the largest one.
import AppKit
import SwiftUI

func rgb(_ v: UInt32) -> Color {
    Color(.sRGB, red: Double((v >> 16) & 0xFF) / 255, green: Double((v >> 8) & 0xFF) / 255, blue: Double(v & 0xFF) / 255)
}

/// One cell: a translucent fill, light caught along the top, a rim brighter at the top-left, and
/// under it the same shape, deeper, for the glass's thickness.
struct GlassCell: View {
    let w: CGFloat, h: CGFloat
    /// How much white the glass holds: the header's cells hold more.
    var fill: Double = 0.30

    var body: some View {
        let shape = RoundedRectangle(cornerRadius: h * 0.30, style: .continuous)
        ZStack {
            shape.fill(Color.black.opacity(0.16))
                .overlay(shape.strokeBorder(Color.white.opacity(0.35), lineWidth: 2))
                .offset(y: h * 0.13)
            shape.fill(Color.white.opacity(fill))
                .overlay(shape.fill(LinearGradient(colors: [.white.opacity(0.42), .clear], startPoint: .top, endPoint: UnitPoint(x: 0.5, y: 0.6))))
                .overlay(shape.fill(LinearGradient(colors: [.clear, .white.opacity(0.18)], startPoint: UnitPoint(x: 0.5, y: 0.7), endPoint: .bottom)))
                .overlay(shape.strokeBorder(LinearGradient(colors: [.white.opacity(0.95), .white.opacity(0.12), .white.opacity(0.55)],
                                                           startPoint: .topLeading, endPoint: .bottomTrailing), lineWidth: 3.5))
        }
        .frame(width: w, height: h)
        .shadow(color: .black.opacity(0.22), radius: 14, y: 10)
    }
}

/// A cell of the table, on a 48 grid: left edge, top, width; the height is the same for all.
struct Cell {
    let x: CGFloat, y: CGFloat, w: CGFloat
    /// How much white its glass holds: the header holds more.
    var fill: Double = 0.26
    /// The active cell, lit like Runbar's cursor.
    var lit = false
}

/// On Apple's 1024 grid: the tile is 824 wide with continuous corners, 100 in from each edge.
struct AppIcon: View {
    /// The table: a header across the top, then 3 rows of 3 cells (an id column, narrower, and two
    /// wider ones), 9 tall with gaps of 4; the active cell in the middle of the last row but one.
    let cells: [Cell] = {
        var cells = [Cell(x: 0, y: 0, w: 48, fill: 0.52)]
        for (r, y) in [CGFloat(13), 26, 39].enumerated() {
            for (c, (x, w)) in [(CGFloat(0), CGFloat(10)), (13, 16), (32, 16)].enumerated() {
                cells.append(Cell(x: x, y: y, w: w, lit: (c, r) == (1, 1)))
            }
        }
        return cells
    }()
    let cellH: CGFloat = 9
    /// One unit of that grid here.
    let u: CGFloat = 13.5

    var body: some View {
        let tile = RoundedRectangle(cornerRadius: 185, style: .continuous)
        let lit = RoundedRectangle(cornerRadius: cellH * u * 0.30, style: .continuous)
        ZStack {
            tile.fill(LinearGradient(colors: [rgb(0x86C3F8), rgb(0x2F7FD8), rgb(0x0F3A78)], startPoint: .topLeading, endPoint: .bottomTrailing))
                .overlay(tile.fill(RadialGradient(colors: [.white.opacity(0.3), .clear], center: UnitPoint(x: 0.22, y: 0.1), startRadius: 0, endRadius: 560)))
                .overlay(tile.strokeBorder(LinearGradient(colors: [.white.opacity(0.75), .white.opacity(0.03), .white.opacity(0.34)],
                                                          startPoint: .topLeading, endPoint: .bottomTrailing), lineWidth: 5))
                .frame(width: 824, height: 824)
                .shadow(color: .black.opacity(0.32), radius: 26, y: 18)
            ZStack(alignment: .topLeading) {
                ForEach(0..<cells.count, id: \.self) { i in
                    let cell = cells[i]
                    if cell.lit {
                        lit.fill(Color.white)
                            .overlay(lit.strokeBorder(LinearGradient(colors: [.white.opacity(0.8), .white.opacity(0.1)], startPoint: .top, endPoint: .bottom), lineWidth: 3))
                            .frame(width: cell.w * u, height: cellH * u)
                            .shadow(color: .white.opacity(0.75), radius: 26)
                            .shadow(color: .white.opacity(0.75), radius: 8)
                            .offset(x: cell.x * u, y: cell.y * u)
                    } else {
                        GlassCell(w: cell.w * u, h: cellH * u, fill: cell.fill)
                            .offset(x: cell.x * u, y: cell.y * u)
                    }
                }
            }
            .frame(width: 48 * u, height: 48 * u, alignment: .topLeading)
        }
        .frame(width: 1024, height: 1024)
    }
}

@MainActor
func png(_ px: Int) -> Data {
    let renderer = ImageRenderer(content: AppIcon())
    renderer.scale = CGFloat(px) / 1024
    renderer.isOpaque = false
    guard let image = renderer.cgImage,
          let data = NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:]) else {
        fatalError("couldn't draw the icon at \(px) px")
    }
    return data
}

let args = CommandLine.arguments
guard args.count == 2, args[1].hasSuffix(".icns") || args[1].hasSuffix(".png") else {
    FileHandle.standardError.write("usage: swift scripts/app-icon.swift <out.icns | preview.png>\n".data(using: .utf8)!)
    exit(2)
}
let out = URL(fileURLWithPath: args[1])
try FileManager.default.createDirectory(at: out.deletingLastPathComponent(), withIntermediateDirectories: true)

if args[1].hasSuffix(".png") {
    try MainActor.assumeIsolated { try png(1024).write(to: out) }
    print("✓ \(out.path)")
    exit(0)
}

let iconset = FileManager.default.temporaryDirectory.appendingPathComponent("AppIcon-\(getpid()).iconset")
try FileManager.default.createDirectory(at: iconset, withIntermediateDirectories: true)
defer { try? FileManager.default.removeItem(at: iconset) }

MainActor.assumeIsolated {
    for points in [16, 32, 128, 256, 512] {
        for scale in [1, 2] {
            let name = scale == 1 ? "icon_\(points)x\(points).png" : "icon_\(points)x\(points)@2x.png"
            try! png(points * scale).write(to: iconset.appendingPathComponent(name))
        }
    }
}

let iconutil = Process()
iconutil.executableURL = URL(fileURLWithPath: "/usr/bin/iconutil")
iconutil.arguments = ["-c", "icns", iconset.path, "-o", out.path]
try iconutil.run()
iconutil.waitUntilExit()
guard iconutil.terminationStatus == 0 else { exit(iconutil.terminationStatus) }
print("✓ \(out.path)")
