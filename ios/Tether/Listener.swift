import Darwin
import Foundation
import TetherCore

/// Accepts connections on 127.0.0.1:27183.
///
/// usbmuxd on the laptop reaches this port through the Lightning cable (the
/// same mechanism Xcode and PeerTalk use): the connection shows up here as a
/// local TCP connection. Bound to loopback only, so nothing on Wi-Fi can
/// connect, and iOS doesn't ask for the Local Network permission.
final class Listener {
    private var fd: Int32 = -1
    private var running = false
    private let lock = NSLock()
    private let onAccept: (Int32) -> Void
    private let onError: (String) -> Void

    init(onAccept: @escaping (Int32) -> Void, onError: @escaping (String) -> Void) {
        self.onAccept = onAccept
        self.onError = onError
    }

    func start() {
        lock.lock(); defer { lock.unlock() }
        guard !running else { return }
        let s = socket(AF_INET, SOCK_STREAM, 0)
        guard s >= 0 else { return onError("socket: \(errnoString())") }
        var yes: Int32 = 1
        setsockopt(s, SOL_SOCKET, SO_REUSEADDR, &yes, socklen_t(MemoryLayout<Int32>.size))
        var addr = sockaddr_in()
        addr.sin_len = UInt8(MemoryLayout<sockaddr_in>.size)
        addr.sin_family = sa_family_t(AF_INET)
        addr.sin_port = defaultPort.bigEndian
        addr.sin_addr.s_addr = INADDR_LOOPBACK.bigEndian
        let bound = withUnsafePointer(to: &addr) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
                bind(s, $0, socklen_t(MemoryLayout<sockaddr_in>.size))
            }
        }
        guard bound == 0, listen(s, 1) == 0 else {
            let e = errnoString()
            close(s)
            return onError("cannot listen on port \(defaultPort): \(e)")
        }
        fd = s
        running = true
        let t = Thread { [weak self] in self?.acceptLoop(s) }
        t.name = "listener"
        t.start()
    }

    func stop() {
        lock.lock(); defer { lock.unlock() }
        running = false // the accept loop notices within one poll interval and closes the socket
    }

    private func acceptLoop(_ s: Int32) {
        // poll() with a timeout instead of a blocking accept(): closing a
        // listening socket doesn't reliably wake accept() on Darwin.
        var pfd = pollfd(fd: s, events: Int16(POLLIN), revents: 0)
        while isRunning() {
            if poll(&pfd, 1, 300) > 0 {
                let c = accept(s, nil, nil)
                if c >= 0 { onAccept(c) }
            }
        }
        close(s)
    }

    private func isRunning() -> Bool {
        lock.lock(); defer { lock.unlock() }
        return running
    }
}

func errnoString() -> String { String(cString: strerror(errno)) }
