import TetherCore
import UIKit

/// Full screen: the laptop's video when connected, a status screen otherwise.
/// Three-finger double tap toggles the latency overlay (remembered).
final class ViewController: UIViewController {
    private let video = VideoView()
    private let statusLabel = UILabel()
    private let statsLabel = UILabel()
    private var listener: Listener!
    private var session: Session?
    private var overlayOn: Bool {
        get { UserDefaults.standard.bool(forKey: "overlay") }
        set { UserDefaults.standard.set(newValue, forKey: "overlay") }
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .black

        video.frame = view.bounds
        video.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        video.isHidden = true
        view.addSubview(video)

        statusLabel.textColor = .white
        statusLabel.font = .systemFont(ofSize: 30, weight: .semibold)
        statusLabel.numberOfLines = 0
        statusLabel.textAlignment = .center
        statsLabel.textColor = .white
        statsLabel.backgroundColor = UIColor.black.withAlphaComponent(0.65)
        statsLabel.font = .monospacedSystemFont(ofSize: 14, weight: .regular)
        statsLabel.numberOfLines = 0
        statsLabel.textAlignment = .left
        statsLabel.isUserInteractionEnabled = false
        for l in [statusLabel, statsLabel] {
            l.translatesAutoresizingMaskIntoConstraints = false
            view.addSubview(l)
        }
        NSLayoutConstraint.activate([
            statusLabel.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            statusLabel.centerYAnchor.constraint(equalTo: view.centerYAnchor),
            statusLabel.widthAnchor.constraint(lessThanOrEqualTo: view.widthAnchor, multiplier: 0.85),
            statsLabel.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 12),
            statsLabel.topAnchor.constraint(equalTo: view.topAnchor, constant: 12),
        ])

        let toggle = UITapGestureRecognizer(target: self, action: #selector(toggleOverlay))
        toggle.numberOfTouchesRequired = 3
        toggle.numberOfTapsRequired = 2
        toggle.cancelsTouchesInView = false
        toggle.delaysTouchesEnded = false
        view.addGestureRecognizer(toggle)

        listener = Listener(
            onAccept: { [weak self] fd in DispatchQueue.main.async { self?.accepted(fd) } },
            onError: { [weak self] e in DispatchQueue.main.async { self?.show(.waiting(lastError: e)) } }
        )
        show(.waiting(lastError: nil))

        let nc = NotificationCenter.default
        nc.addObserver(self, selector: #selector(becameActive), name: UIApplication.didBecomeActiveNotification, object: nil)
        nc.addObserver(self, selector: #selector(enteredBackground), name: UIApplication.didEnterBackgroundNotification, object: nil)
    }

    // The iPad is a monitor: no status bar, no home indicator, landscape only,
    // and edge swipes go to the laptop first (a second swipe reaches iPadOS).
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

    @objc private func toggleOverlay() {
        overlayOn.toggle()
        statsLabel.isHidden = !overlayOn || video.isHidden
    }

    private func accepted(_ fd: Int32) {
        session?.close("replaced by a new connection")
        let s = Session(fd: fd, video: video)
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
            statusLabel.isHidden = true
            video.isHidden = false
            statsLabel.isHidden = !overlayOn
            UIApplication.shared.isIdleTimerDisabled = true // keep the screen on while in use
        case let .waiting(lastError):
            video.isHidden = true
            video.clear()
            statusLabel.isHidden = false
            statsLabel.isHidden = true
            statsLabel.text = nil
            var text = "Waiting for laptop…\n\nPlug in the cable and run `tether` on the laptop."
            if let e = lastError { text += "\n\nLast disconnect: \(e)" }
            statusLabel.text = text
            UIApplication.shared.isIdleTimerDisabled = false
        }
    }
}
