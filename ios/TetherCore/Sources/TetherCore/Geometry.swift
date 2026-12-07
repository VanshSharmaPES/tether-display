import CoreGraphics
import Foundation

/// Where the video sits inside the view: aspect-fit, centred (mirroring a
/// 16:9 laptop panel on the 4:3 iPad leaves bars top and bottom).
public func aspectFitRect(video: CGSize, in bounds: CGRect) -> CGRect {
    guard video.width > 0, video.height > 0, bounds.width > 0, bounds.height > 0 else { return bounds }
    let scale = min(bounds.width / video.width, bounds.height / video.height)
    let size = CGSize(width: video.width * scale, height: video.height * scale)
    return CGRect(x: bounds.midX - size.width / 2, y: bounds.midY - size.height / 2,
                  width: size.width, height: size.height)
}

/// A point in the view -> protocol coordinates (0...65535 over the video).
/// Touches on the bars are clamped to the nearest video edge.
public func normalize(_ p: CGPoint, in content: CGRect) -> (x: UInt16, y: UInt16) {
    func n(_ v: CGFloat, _ origin: CGFloat, _ len: CGFloat) -> UInt16 {
        guard len > 0 else { return 0 }
        let f = min(max((v - origin) / len, 0), 1)
        return UInt16((f * CGFloat(coordMax)).rounded())
    }
    return (n(p.x, content.minX, content.width), n(p.y, content.minY, content.height))
}

/// Apple Pencil angles -> tablet tilt in degrees from vertical (-90...90).
/// altitude: 0 = flat on the glass, pi/2 = upright. azimuth: direction the
/// pencil leans, in the view's coordinate system.
public func penTilt(altitude: CGFloat, azimuth: CGFloat) -> (x: Int8, y: Int8) {
    let lean = (CGFloat.pi / 2 - altitude) * 180 / .pi
    func clamp(_ v: CGFloat) -> Int8 { Int8(max(-90, min(90, v.rounded()))) }
    return (clamp(lean * cos(azimuth)), clamp(lean * sin(azimuth)))
}
