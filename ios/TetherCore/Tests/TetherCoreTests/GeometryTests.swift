import CoreGraphics
import XCTest
@testable import TetherCore

final class GeometryTests: XCTestCase {
    func testExtendModeFillsTheScreen() {
        // 1620x1215 stream on the iPad (1080x810 points): same 4:3 shape.
        let r = aspectFitRect(video: CGSize(width: 1620, height: 1215), in: CGRect(x: 0, y: 0, width: 1080, height: 810))
        XCTAssertEqual(r, CGRect(x: 0, y: 0, width: 1080, height: 810))
    }

    func testMirrorOf16by9IsLetterboxed() {
        let r = aspectFitRect(video: CGSize(width: 1920, height: 1080), in: CGRect(x: 0, y: 0, width: 1080, height: 810))
        XCTAssertEqual(r.width, 1080, accuracy: 0.001)
        XCTAssertEqual(r.height, 607.5, accuracy: 0.001)
        XCTAssertEqual(r.minY, 101.25, accuracy: 0.001)
    }

    func testNormalizeCornersCentreAndBars() {
        let c = CGRect(x: 0, y: 101.25, width: 1080, height: 607.5)
        XCTAssertTrue(normalize(CGPoint(x: 0, y: 101.25), in: c) == (0, 0))
        XCTAssertTrue(normalize(CGPoint(x: 1080, y: 708.75), in: c) == (coordMax, coordMax))
        XCTAssertTrue(normalize(CGPoint(x: 540, y: 405), in: c) == (32768, 32768))
        XCTAssertTrue(normalize(CGPoint(x: -5, y: 10), in: c) == (0, 0), "bars clamp to the edge")
    }

    func testPenTilt() {
        XCTAssertTrue(penTilt(altitude: .pi / 2, azimuth: 0) == (0, 0), "upright")
        XCTAssertTrue(penTilt(altitude: .pi / 4, azimuth: 0) == (45, 0), "leaning right")
        XCTAssertTrue(penTilt(altitude: .pi / 4, azimuth: .pi / 2) == (0, 45), "leaning down")
        XCTAssertTrue(penTilt(altitude: 0, azimuth: .pi) == (-90, 0), "flat, leaning left")
    }
}
