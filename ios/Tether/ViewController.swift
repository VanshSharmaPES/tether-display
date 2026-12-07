import UIKit

/// Full-screen status + (Phase 2) a test pattern while connected.
final class ViewController: UIViewController {
    private let pattern = TestPatternView()
    private let statusLabel = UILabel()
    private let statsLabel = UILabel()
    private var listener: Listener!
    private var session: Session?

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black

        pattern.frame = view.bounds
        pattern.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        pattern.isHidden = true
        view.addSubview(pattern)

        statusLabel.textColor = .white
        statusLabel.font = .systemFont(ofSize: 34, weight: .semibold)
        statusLabel.numberOfLines = 0
        statusLabel.textAlignment = .center
        statsLabel.textColor = .white
        statsLabel.backgroundColor = UIColor.black.withAlphaComponent(0.6)
        statsLabel.font = .monospacedSystemFont(ofSize: 15, weight: .regular)
        statsLabel.numberOfLines = 0
        statsLabel.textAlignment = .center
        for l in [statusLabel, statsLabel] {
            l.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(l)
        }
        NSLayoutConstraint.activate([
            statusLabel.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            statusLabel.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            statusLabel.widthAnchor.constraint(lessThanOrEqualTo: view.widthAnchor, multiplier: 0.85),
            statsLabel.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            statsLabel.bottomAnchor.constraint(equalTo: view.bottomAnchor, constant: -24),
        ])

        listener = Listener(
            onAccept: { [weak self] fd in DispatchQueue.main.async { self?.accepted(fd) } },
            onError: { [weak self] e in DispatchQueue.main.async { self?.show(.waiting(lastError: e)) } }
        )
        show(.waiting(lastError: nil))

        let nc = NotificationCenter.default
        nc.addObserver(self, selector: #selector(becameActive), name: UIApplication.didBecomeActiveNotification, object: nil)
        nc.addObserver(self, selector: #selector(enteredBackground), name: UIApplication.didEnterBackgroundNotification, object: nil)
    }

    // The iPad is a monitor: no status bar, no home indicator, landscape only.
    override var prefersStatusBarHidden: Bool { true }
    override var prefersHomeIndicatorAutoHidden: Bool { true }
    override var preferredScreenEdgesDeferringSystemGestures: UIRectEdge { .all }
    override var supportedInterfaceOrientations: UIInterfaceOrientationMask { .landscape }

    @objc private func becameActive() { listener.start() }

    @objc private func enteredBackground() {
        // iOS suspends us in the background anyway; close cleanly so the
        // laptop removes the virtual monitor right away.
        session?.close("app went to the background")
        listener.stop()
    }

    private func accepted(_ fd: Int32) {
        session?.close("replaced by a new connection")
        let s = Session(fd: fd)
        s.onStatus = { [weak self, weak s] st in
            guard let self = self, let s = s, s === self.session else { return }
            self.show(st)
        }
        s.onStats = { [weak self] line in self?.statsLabel.text = line }
        session = s
        s.start()
    }

    private func show(_ st: Session.Status) {
        switch st {
        case .connected:
            statusLabel.text = "Connected"
            statusLabel.isHidden = true
            pattern.isHidden = false
            statsLabel.isHidden = false
            UIApplication.shared.isIdleTimerDisabled = true // keep the screen on while in use
        case let .waiting(lastError):
            pattern.isHidden = true
            statusLabel.isHidden = false
            statsLabel.isHidden = true
            statsLabel.text = nil
            var text = "Waiting for laptop…\n\nPlug in the cable and run `tether` on the laptop."
            if let e = lastError { text += "\n\nError: \(e)" }
            statusLabel.text = text
            UIApplication.shared.isIdleTimerDisabled = false
        }
    }
}

/// Colour bars, grey ramp and a 1-px border: checks colours, scaling and
/// that nothing is cropped at the edges.
final class TestPatternView: UIView {
    override init(frame: CGRect) {
        super.init(frame: frame)
        contentMode = .redraw
        isOpaque = true
    }
    required init?(coder: NSCoder) { fatalError() }

    override func draw(_ rect: CGRect) {
        guard let g = UIGraphicsGetCurrentContext() else { return }
        let b = bounds
        let bars: [UIColor] = [.white, .yellow, .cyan, .green, .magenta, .red, .blue]
        let w = b.width / CGFloat(bars.count)
        for (i, c) in bars.enumerated() {
            c.setFill()
            g.fill(CGRect(x: CGFloat(i) * w, y: 0, width: w + 1, height: b.height * 0.66))
        }
        let steps = 16
        let sw = b.width / CGFloat(steps)
        for i in 0..<steps {
            UIColor(white: CGFloat(i) / CGFloat(steps - 1), alpha: 1).setFill()
            g.fill(CGRect(x: CGFloat(i) * sw, y: b.height * 0.66, width: sw + 1, height: b.height * 0.34))
        }
        UIColor.white.setStroke()
        g.setLineWidth(1 / (window?.screen.scale ?? 2))
        g.stroke(b.insetBy(dx: 0.5, dy: 0.5))
        let title = "tether test pattern" as NSString
        let attrs: [NSAttributedString.Key: Any] = [
            .font: UIFont.systemFont(ofSize: 40, weight: .bold),
            .foregroundColor: UIColor.black,
        ]
        let size = title.size(withAttributes: attrs)
        title.draw(at: CGPoint(x: (b.width - size.width) / 2, y: b.height * 0.33 - size.height / 2), withAttributes: attrs)
    }
}
