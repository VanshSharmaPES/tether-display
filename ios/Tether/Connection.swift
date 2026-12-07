import Darwin
import Foundation
import TetherCore

/// One connected laptop: a reader thread that parses messages, and a serial
/// queue for writes. Input (Phase 4) will go through the same write queue,
/// which never holds video, so it is never stuck behind a frame.
final class Connection {
    private let fd: Int32
    private let writeQueue = DispatchQueue(label: "tether.write", qos: .userInteractive)
    private let lock = NSLock()
    private var closed = false
    private var reason = ""

    var onMessage: (Msg) -> Void = { _ in }
    /// Called once, from the reader thread, after the socket is gone.
    var onClose: (String) -> Void = { _ in }

    init(fd: Int32) {
        self.fd = fd
        var one: Int32 = 1
        // A write to a dead socket must return EPIPE, not kill the app with SIGPIPE.
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
        // Pings/input are tiny; never let Nagle delay them.
        setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, socklen_t(MemoryLayout<Int32>.size))
    }

    func start() {
        let t = Thread { [weak self] in self?.readLoop() }
        t.name = "reader"
        t.qualityOfService = .userInteractive
        t.start()
    }

    func send(_ m: Msg) {
        let bytes = m.encode()
        writeQueue.async { [weak self] in
            guard let self = self, !self.isClosed else { return }
            var off = 0
            while off < bytes.count {
                let n = bytes[off...].withUnsafeBytes { Darwin.write(self.fd, $0.baseAddress, $0.count) }
                if n <= 0 {
                    if n < 0 && errno == EINTR { continue }
                    self.close("write failed: \(errnoString())")
                    return
                }
                off += n
            }
        }
    }

    /// Safe from any thread; the reader thread then finishes and reports.
    func close(_ why: String) {
        lock.lock()
        if !closed {
            closed = true
            reason = why
            shutdown(fd, SHUT_RDWR) // wakes the blocked read()
        }
        lock.unlock()
    }

    private var isClosed: Bool {
        lock.lock(); defer { lock.unlock() }
        return closed
    }

    private func readLoop() {
        var parser = FrameParser()
        var buf = [UInt8](repeating: 0, count: 256 * 1024)
        loop: while true {
            let n = buf.withUnsafeMutableBytes { Darwin.read(fd, $0.baseAddress, $0.count) }
            if n == 0 { close("laptop disconnected"); break }
            if n < 0 {
                if errno == EINTR { continue }
                close("read failed: \(errnoString())")
                break
            }
            buf.withUnsafeBytes { parser.append(UnsafeRawBufferPointer(rebasing: $0[0..<n])) }
            do {
                while let m = try parser.next() { onMessage(m) }
            } catch {
                close("protocol error: \(error)")
                break loop
            }
        }
        // Close the fd on the write queue, after any write in flight, so a
        // late write can never hit a reused fd number.
        writeQueue.async { [fd] in Darwin.close(fd) }
        lock.lock(); let why = reason; lock.unlock()
        onClose(why)
    }
}
