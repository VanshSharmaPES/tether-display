import CoreMedia
import CoreVideo
import Foundation
import VideoToolbox

/// Hardware H.264 decode with VideoToolbox, tuned for latency.
///
/// - The host sends Annex-B access units with SPS/PPS before every IDR. We
///   pull those out to build the format description and convert the rest to
///   AVCC (4-byte length prefixes), which is what VideoToolbox wants.
/// - Decoding is synchronous on the caller's (socket reader) thread: no queue,
///   one frame in, one frame out. If decoding ever fell behind, TCP
///   backpressure makes the host drop old frames instead of anything piling
///   up here.
/// - `RealTime` tells VideoToolbox to favour speed; there are no B-frames,
///   so no reordering delay.
final class VideoDecoder {
    enum Failure: Error { case needKeyframe, decode(OSStatus) }

    private var session: VTDecompressionSession?
    private var format: CMVideoFormatDescription?
    private var sps: [UInt8] = []
    private var pps: [UInt8] = []

    /// Video size from the current SPS (pixels).
    private(set) var dimensions = CMVideoDimensions(width: 0, height: 0)

    deinit { invalidate() }

    func invalidate() {
        if let s = session { VTDecompressionSessionInvalidate(s) }
        session = nil
    }

    /// Decode one access unit. Returns the decoded frame (NV12, IOSurface-backed).
    func decode(_ au: Data) throws -> CVPixelBuffer {
        var avcc = Data(capacity: au.count)
        var newSPS: [UInt8]?
        var newPPS: [UInt8]?
        for nal in annexBUnits(au) {
            guard let first = nal.first else { continue }
            switch first & 0x1f {
            case 7: newSPS = Array(nal)
            case 8: newPPS = Array(nal)
            case 9: continue // access unit delimiter: not needed
            default:
                var len = UInt32(nal.count).bigEndian
                withUnsafeBytes(of: &len) { avcc.append(contentsOf: $0) }
                avcc.append(contentsOf: nal)
            }
        }
        if let s = newSPS, let p = newPPS, s != sps || p != pps || session == nil {
            try configure(sps: s, pps: p)
        }
        guard let session = session, let format = format else { throw Failure.needKeyframe }
        guard !avcc.isEmpty else { throw Failure.needKeyframe }

        let sample = try makeSample(avcc, format: format)
        var output: CVPixelBuffer?
        var decodeStatus: OSStatus = noErr
        let status = VTDecompressionSessionDecodeFrame(session, sampleBuffer: sample, flags: [],
                                                       infoFlagsOut: nil) { st, _, image, _, _ in
            decodeStatus = st
            output = image
        }
        if status != noErr { throw Failure.decode(status) }
        // Synchronous decode (no async flag) calls the handler before
        // returning; this is a no-op safety net in case VideoToolbox doesn't.
        VTDecompressionSessionWaitForAsynchronousFrames(session)
        if decodeStatus != noErr { throw Failure.decode(decodeStatus) }
        guard let frame = output else { throw Failure.decode(-1) }
        return frame
    }

    private func configure(sps: [UInt8], pps: [UInt8]) throws {
        var fmt: CMVideoFormatDescription?
        let st = sps.withUnsafeBufferPointer { s in
            pps.withUnsafeBufferPointer { p in
                let ptrs = [s.baseAddress!, p.baseAddress!]
                let sizes = [s.count, p.count]
                return CMVideoFormatDescriptionCreateFromH264ParameterSets(
                    allocator: kCFAllocatorDefault, parameterSetCount: 2, parameterSetPointers: ptrs,
                    parameterSetSizes: sizes, nalUnitHeaderLength: 4, formatDescriptionOut: &fmt)
            }
        }
        guard st == noErr, let newFormat = fmt else { throw Failure.decode(st) }
        self.sps = sps
        self.pps = pps
        dimensions = CMVideoFormatDescriptionGetDimensions(newFormat)

        if let s = session, VTDecompressionSessionCanAcceptFormatDescription(s, formatDescription: newFormat) {
            format = newFormat
            return
        }
        invalidate()
        let attrs: [CFString: Any] = [
            kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            kCVPixelBufferIOSurfacePropertiesKey: [:] as [CFString: Any], // zero-copy to the display layer
        ]
        var s: VTDecompressionSession?
        let cst = VTDecompressionSessionCreate(allocator: kCFAllocatorDefault, formatDescription: newFormat,
                                               decoderSpecification: nil, imageBufferAttributes: attrs as CFDictionary,
                                               outputCallback: nil, decompressionSessionOut: &s)
        guard cst == noErr, let newSession = s else { throw Failure.decode(cst) }
        VTSessionSetProperty(newSession, key: kVTDecompressionPropertyKey_RealTime, value: kCFBooleanTrue)
        session = newSession
        format = newFormat
    }

    private func makeSample(_ avcc: Data, format: CMVideoFormatDescription) throws -> CMSampleBuffer {
        var block: CMBlockBuffer?
        var st = CMBlockBufferCreateWithMemoryBlock(allocator: kCFAllocatorDefault, memoryBlock: nil,
                                                    blockLength: avcc.count, blockAllocator: kCFAllocatorDefault,
                                                    customBlockSource: nil, offsetToData: 0, dataLength: avcc.count,
                                                    flags: 0, blockBufferOut: &block)
        guard st == noErr, let b = block else { throw Failure.decode(st) }
        st = avcc.withUnsafeBytes { CMBlockBufferReplaceDataBytes(with: $0.baseAddress!, blockBuffer: b, offsetIntoDestination: 0, dataLength: avcc.count) }
        guard st == noErr else { throw Failure.decode(st) }
        var sample: CMSampleBuffer?
        var size = avcc.count
        st = CMSampleBufferCreateReady(allocator: kCFAllocatorDefault, dataBuffer: b, formatDescription: format,
                                       sampleCount: 1, sampleTimingEntryCount: 0, sampleTimingArray: nil,
                                       sampleSizeEntryCount: 1, sampleSizeArray: &size, sampleBufferOut: &sample)
        guard st == noErr, let s = sample else { throw Failure.decode(st) }
        return s
    }
}

/// Split an Annex-B byte stream into NAL units (without start codes).
func annexBUnits(_ d: Data) -> [Data.SubSequence] {
    var units: [Data.SubSequence] = []
    let bytes = [UInt8](d)
    var i = 0
    var start = -1
    while i + 2 < bytes.count {
        if bytes[i] == 0, bytes[i + 1] == 0, bytes[i + 2] == 1 {
            if start >= 0 {
                var end = i
                if end > start, bytes[end - 1] == 0 { end -= 1 } // 4-byte start code
                units.append(d[d.startIndex + start ..< d.startIndex + end])
            }
            i += 3
            start = i
        } else {
            i += 1
        }
    }
    if start >= 0, start < bytes.count {
        units.append(d[d.startIndex + start ..< d.endIndex])
    }
    return units
}
