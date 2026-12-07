import AVFoundation
import TetherCore
import UIKit

/// Shows decoded frames and captures finger + Apple Pencil input.
///
/// Presentation: AVSampleBufferDisplayLayer fed with already-decoded
/// CVPixelBuffers marked "display immediately". The IOSurface goes straight to
/// the compositor (no copy, no Metal code), and we still get to measure decode
/// time ourselves because VideoToolbox runs in VideoDecoder.
final class VideoView: UIView {
    override class var layerClass: AnyClass { AVSampleBufferDisplayLayer.self }
    private var displayLayer: AVSampleBufferDisplayLayer { layer as! AVSampleBufferDisplayLayer }

    /// Sends an input message to the laptop (never queued behind video).
    var send: (Msg) -> Void = { _ in }

    private let sizeLock = NSLock()
    private var _videoSize = CGSize(width: 1620, height: 1215)
    /// Pixel size of the stream; decides the aspect-fit rect used for input.
    var videoSize: CGSize {
        get { sizeLock.lock(); defer { sizeLock.unlock() }; return _videoSize }
        set { sizeLock.lock(); _videoSize = newValue; sizeLock.unlock() }
    }

    private var slots: [ObjectIdentifier: UInt8] = [:]
    private var pencilDown = false

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .black
        displayLayer.videoGravity = .resizeAspect
        isMultipleTouchEnabled = true
    }
    required init?(coder: NSCoder) { fatalError() }

    /// Called from the socket reader thread.
    func show(_ frame: CVPixelBuffer) {
        var fmt: CMVideoFormatDescription?
        CMVideoFormatDescriptionCreateForImageBuffer(allocator: kCFAllocatorDefault, imageBuffer: frame, formatDescriptionOut: &fmt)
        guard let format = fmt else { return }
        var timing = CMSampleTimingInfo(duration: .invalid, presentationTimeStamp: .invalid, decodeTimeStamp: .invalid)
        var sample: CMSampleBuffer?
        CMSampleBufferCreateReadyWithImageBuffer(allocator: kCFAllocatorDefault, imageBuffer: frame,
                                                 formatDescription: format, sampleTiming: &timing, sampleBufferOut: &sample)
        guard let s = sample else { return }
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(s, createIfNecessary: true),
           CFArrayGetCount(attachments) > 0 {
            let dict = unsafeBitCast(CFArrayGetValueAtIndex(attachments, 0), to: CFMutableDictionary.self)
            CFDictionarySetValue(dict, Unmanaged.passUnretained(kCMSampleAttachmentKey_DisplayImmediately).toOpaque(),
                                 Unmanaged.passUnretained(kCFBooleanTrue).toOpaque())
        }
        // Never let the layer build a backlog: if it can't take this frame
        // right now (or failed), start over with the newest one.
        if displayLayer.status == .failed || !displayLayer.isReadyForMoreMediaData {
            displayLayer.flush()
        }
        displayLayer.enqueue(s)
    }

    func clear() {
        displayLayer.flushAndRemoveImage()
    }

    // MARK: - Input

    private var contentRect: CGRect { aspectFitRect(video: videoSize, in: bounds) }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) { handle(touches, event, ended: false) }
    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) { handle(touches, event, ended: false) }
    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) { handle(touches, event, ended: true) }
    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) { handle(touches, event, ended: true) }

    private func handle(_ touches: Set<UITouch>, _ event: UIEvent?, ended: Bool) {
        let content = contentRect
        var fingers: [TouchPoint] = []
        for t in touches {
            if t.type == .pencil {
                // Coalesced touches: the Pencil reports at 240 Hz but UIKit
                // delivers at the display rate; sending every sample gives
                // smooth strokes.
                let samples = event?.coalescedTouches(for: t) ?? [t]
                for s in samples {
                    sendPen(s, content: content, touching: !ended)
                }
                if ended { send(.pen(Pen())) } // lifted: proximity out
                pencilDown = !ended
            } else {
                // Simple palm rejection: ignore fingers while the Pencil is down.
                if pencilDown && !ended { continue }
                let id = ObjectIdentifier(t)
                let slot: UInt8
                if let s = slots[id] {
                    slot = s
                } else {
                    guard !ended, let free = (0..<10).map(UInt8.init).first(where: { !slots.values.contains($0) }) else { continue }
                    slot = free
                    slots[id] = free
                }
                let n = normalize(t.location(in: self), in: content)
                fingers.append(TouchPoint(slot: slot, down: !ended, x: n.x, y: n.y))
                if ended { slots[id] = nil }
            }
        }
        if !fingers.isEmpty { send(.touch(fingers)) }
    }

    private func sendPen(_ t: UITouch, content: CGRect, touching: Bool) {
        let n = normalize(t.preciseLocation(in: self), in: content)
        let tilt = penTilt(altitude: t.altitudeAngle, azimuth: t.azimuthAngle(in: self))
        var p = Pen()
        p.touching = touching
        p.inRange = true
        p.x = n.x
        p.y = n.y
        let force = t.maximumPossibleForce > 0 ? t.force / t.maximumPossibleForce : 0
        p.pressure = touching ? UInt16(min(max(force, 0), 1) * CGFloat(coordMax)) : 0
        p.tiltX = tilt.x
        p.tiltY = tilt.y
        send(.pen(p))
    }
}
