import AppKit

/// The menu bar item's icon: a template image (black on a clear background), so the system
/// colours it for a light or a dark menu bar. It is the DSA window and its two antennae as a
/// 1 pt line, like the system's own menu bar glyphs.
///
/// DSA.app carries the image as `MenuBarTemplate.png` and `MenuBarTemplate@2x.png`, rendered
/// from `dsa/brand/menubar-template.svg`. A copy of the app run outside its bundle draws the
/// same shape here instead.
enum MenuBarIcon {
    static let template: NSImage = {
        let image = Bundle.main.image(forResource: "MenuBarTemplate") ?? drawn()
        image.size = NSSize(width: 18, height: 18)
        image.isTemplate = true
        image.accessibilityDescription = "DSA"
        return image
    }()

    /// The glyph on the 18 point grid of its master SVG.
    private static func drawn() -> NSImage {
        NSImage(size: NSSize(width: 18, height: 18), flipped: true) { _ in
            NSColor.black.setStroke()
            let glyph = NSBezierPath()
            glyph.move(to: NSPoint(x: 6, y: 5.5))
            glyph.line(to: NSPoint(x: 4.5, y: 3))
            glyph.move(to: NSPoint(x: 12, y: 5.5))
            glyph.line(to: NSPoint(x: 13.5, y: 3))
            glyph.append(NSBezierPath(roundedRect: NSRect(x: 2.5, y: 5.5, width: 13, height: 9), xRadius: 2, yRadius: 2))
            glyph.move(to: NSPoint(x: 2.5, y: 8.5))
            glyph.line(to: NSPoint(x: 15.5, y: 8.5))
            glyph.lineWidth = 1
            glyph.lineCapStyle = .round
            glyph.lineJoinStyle = .round
            glyph.stroke()
            return true
        }
    }
}
