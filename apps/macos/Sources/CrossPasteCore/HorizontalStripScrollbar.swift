import AppKit
import SwiftUI

/// Pure geometry math for the bottom-docked horizontal card-strip scrollbar, matching Kotlin
/// `SidePasteboardContentView.kt`'s `HorizontalScrollbar` (`thickness = 6pt`, `minThumbWidth = 16pt`).
public struct HorizontalScrollbarMetrics: Equatable, Sendable {
    public static let thickness: CGFloat = 6
    public static let cornerRadius: CGFloat = 3
    public static let minThumbWidth: CGFloat = 16
    public static let hitAreaHeight: CGFloat = 10
    public static let bottomInset: CGFloat = 2
    public static let horizontalInset: CGFloat = 4

    public let isScrollable: Bool
    public let maxScrollOffset: CGFloat
    public let thumbWidth: CGFloat
    public let thumbOffsetX: CGFloat

    public init(
        contentOffsetX: CGFloat,
        viewportWidth: CGFloat,
        contentWidth: CGFloat,
        trackWidth: CGFloat,
        minThumbWidth: CGFloat = HorizontalScrollbarMetrics.minThumbWidth
    ) {
        let maxOffset = max(0, contentWidth - viewportWidth)
        self.maxScrollOffset = maxOffset

        guard maxOffset > 1, contentWidth > 0, viewportWidth > 0, trackWidth > 0 else {
            self.isScrollable = false
            self.thumbWidth = 0
            self.thumbOffsetX = 0
            return
        }

        self.isScrollable = true
        let proportionalWidth = trackWidth * (viewportWidth / contentWidth)
        let clampedThumbWidth = min(trackWidth, max(minThumbWidth, proportionalWidth))
        self.thumbWidth = clampedThumbWidth

        let progress = min(max(contentOffsetX / maxOffset, 0), 1)
        self.thumbOffsetX = (trackWidth - clampedThumbWidth) * progress
    }

    /// Maps a thumb leading position on the track back to a content scroll offset.
    public static func contentOffsetX(
        forThumbOffsetX thumbOffsetX: CGFloat,
        thumbWidth: CGFloat,
        trackWidth: CGFloat,
        maxScrollOffset: CGFloat
    ) -> CGFloat {
        let maxThumbOffset = max(0, trackWidth - thumbWidth)
        guard maxThumbOffset > 0, maxScrollOffset > 0 else { return 0 }
        let progress = min(max(thumbOffsetX / maxThumbOffset, 0), 1)
        return progress * maxScrollOffset
    }
}

/// Tracks horizontal scroll position for the card strip and manages the auto-hide lifecycle so the
/// scrollbar only appears during scrolling (or direct pointer hover/drag) and fades out after 1 s,
/// matching Kotlin `SidePasteboardContentView.kt`.
@MainActor
public final class HorizontalScrollController: ObservableObject {
    @Published public private(set) var contentOffsetX: CGFloat = 0
    @Published public private(set) var viewportWidth: CGFloat = 0
    @Published public private(set) var contentWidth: CGFloat = 0
    @Published public private(set) var isScrollbarVisible: Bool = false
    @Published public private(set) var isHovered: Bool = false
    @Published public private(set) var isDragging: Bool = false

    public var hideDelayNanoseconds: UInt64

    private weak var scrollView: NSScrollView?
    private var hideTask: Task<Void, Never>?
    private var hasReceivedInitialMetrics: Bool = false

    public init(hideDelayNanoseconds: UInt64 = 1_000_000_000) {
        self.hideDelayNanoseconds = hideDelayNanoseconds
    }

    deinit {
        hideTask?.cancel()
    }

    public var isScrollable: Bool {
        contentWidth > viewportWidth + 1 && viewportWidth > 0
    }

    public func attach(scrollView: NSScrollView) {
        let isNewScrollView = self.scrollView !== scrollView
        self.scrollView = scrollView
        if isNewScrollView {
            resetVisibility()
        }
        syncFromScrollView()
    }

    public func syncFromScrollView() {
        guard let scrollView, let documentView = scrollView.documentView else { return }
        let clipBounds = scrollView.contentView.bounds
        updateMetrics(
            contentOffsetX: max(0, clipBounds.origin.x),
            viewportWidth: clipBounds.width,
            contentWidth: documentView.bounds.width
        )
    }

    public func updateMetrics(
        contentOffsetX: CGFloat,
        viewportWidth: CGFloat,
        contentWidth: CGFloat
    ) {
        let clampedOffset = max(0, contentOffsetX)
        let offsetChanged = hasReceivedInitialMetrics && abs(clampedOffset - self.contentOffsetX) > 0.5

        if abs(self.contentOffsetX - clampedOffset) > 0.25 {
            self.contentOffsetX = clampedOffset
        }
        if abs(self.viewportWidth - viewportWidth) > 0.25 {
            self.viewportWidth = viewportWidth
        }
        if abs(self.contentWidth - contentWidth) > 0.25 {
            self.contentWidth = contentWidth
        }

        if !hasReceivedInitialMetrics && viewportWidth > 0 {
            hasReceivedInitialMetrics = true
        }

        guard isScrollable else {
            hideTask?.cancel()
            hideTask = nil
            if isScrollbarVisible {
                isScrollbarVisible = false
            }
            return
        }

        if offsetChanged {
            revealTemporarily()
        }
    }

    public func handleLiveScroll() {
        syncFromScrollView()
        if isScrollable {
            revealTemporarily()
        }
    }

    public func setHovered(_ hovered: Bool) {
        isHovered = hovered
        guard isScrollable else {
            isScrollbarVisible = false
            return
        }
        if hovered {
            hideTask?.cancel()
            hideTask = nil
            isScrollbarVisible = true
        } else if !isDragging {
            scheduleHide()
        }
    }

    public func setDragging(_ dragging: Bool) {
        isDragging = dragging
        guard isScrollable else {
            isScrollbarVisible = false
            return
        }
        if dragging {
            hideTask?.cancel()
            hideTask = nil
            isScrollbarVisible = true
        } else if !isHovered {
            scheduleHide()
        }
    }

    public func scrollTo(offsetX: CGFloat, animated: Bool = false) {
        guard let scrollView, let documentView = scrollView.documentView else { return }
        let clipView = scrollView.contentView
        let maxOffset = max(0, documentView.bounds.width - clipView.bounds.width)
        let targetX = min(max(0, offsetX), maxOffset)
        let targetPoint = NSPoint(x: targetX, y: clipView.bounds.origin.y)
        if animated && !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion {
            NSAnimationContext.runAnimationGroup { context in
                context.duration = 0.12
                context.timingFunction = CAMediaTimingFunction(name: .easeOut)
                clipView.animator().setBoundsOrigin(targetPoint)
            } completionHandler: { [weak self, weak scrollView] in
                Task { @MainActor [weak self, weak scrollView] in
                    if let scrollView {
                        scrollView.reflectScrolledClipView(scrollView.contentView)
                    }
                    self?.syncFromScrollView()
                }
            }
        } else {
            clipView.scroll(to: targetPoint)
            scrollView.reflectScrolledClipView(clipView)
            syncFromScrollView()
        }
    }

    /// Ensures the card at `index` is fully visible inside the horizontal scroll viewport,
    /// scrolling minimally only when clipped or off-screen so already-visible cards do not jump.
    /// Returns `true` when an attached `NSScrollView` handled (or confirmed no-op for) the request.
    @discardableResult
    public func ensureCardVisible(
        at index: Int,
        cardSize: CGFloat,
        spacing: CGFloat,
        animated: Bool = true
    ) -> Bool {
        guard index >= 0, let scrollView, scrollView.documentView != nil else {
            return false
        }
        let clipView = scrollView.contentView
        let viewportWidth = clipView.bounds.width
        guard viewportWidth > 0 else { return false }

        let stride = max(1, cardSize + spacing)
        let cardLeft = spacing + CGFloat(index) * stride
        let cardRight = cardLeft + cardSize
        let viewportLeft = max(0, clipView.bounds.origin.x)
        let viewportRight = viewportLeft + viewportWidth

        if cardLeft < viewportLeft + spacing {
            scrollTo(offsetX: max(0, cardLeft - spacing), animated: animated)
        } else if cardRight + spacing > viewportRight {
            scrollTo(offsetX: max(0, cardRight + spacing - viewportWidth), animated: animated)
        }
        return true
    }

    public func scrollByAccessibilityStep(increment: Bool) {
        guard isScrollable else { return }
        let step = max(1, viewportWidth * 0.8)
        let delta = increment ? step : -step
        scrollTo(offsetX: contentOffsetX + delta)
    }

    public func resetVisibility() {
        hideTask?.cancel()
        hideTask = nil
        hasReceivedInitialMetrics = false
        if contentOffsetX != 0 {
            contentOffsetX = 0
        }
        if isScrollbarVisible {
            isScrollbarVisible = false
        }
        if isHovered {
            isHovered = false
        }
        if isDragging {
            isDragging = false
        }
    }

    private func revealTemporarily() {
        isScrollbarVisible = true
        if !isHovered && !isDragging {
            scheduleHide()
        }
    }

    private func scheduleHide() {
        hideTask?.cancel()
        let delay = hideDelayNanoseconds
        hideTask = Task { @MainActor [weak self] in
            if delay > 0 {
                try? await Task.sleep(nanoseconds: delay)
            }
            guard let self, !Task.isCancelled else { return }
            if !self.isHovered && !self.isDragging {
                self.isScrollbarVisible = false
            }
        }
    }
}

/// Zero-size AppKit observer placed inside the horizontal SwiftUI `ScrollView` so the custom
/// bottom-docked scrollbar stays synchronized with native trackpad, mouse-wheel, and programmatic
/// scrolling.
public struct HorizontalScrollObserver: NSViewRepresentable {
    public let controller: HorizontalScrollController

    public init(controller: HorizontalScrollController) {
        self.controller = controller
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator(controller: controller)
    }

    public func makeNSView(context: Context) -> ObserverNSView {
        let view = ObserverNSView()
        view.onAttach = { [weak coordinator = context.coordinator] observerView in
            coordinator?.attachIfNeeded(from: observerView)
        }
        return view
    }

    public func updateNSView(_ nsView: ObserverNSView, context: Context) {
        context.coordinator.controller = controller
        context.coordinator.attachIfNeeded(from: nsView)
    }

    public final class ObserverNSView: NSView {
        public var onAttach: ((NSView) -> Void)?

        public override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            onAttach?(self)
        }

        public override func viewDidMoveToSuperview() {
            super.viewDidMoveToSuperview()
            onAttach?(self)
        }

        public override func hitTest(_ point: NSPoint) -> NSView? {
            nil
        }
    }

    @MainActor
    public final class Coordinator: NSObject {
        var controller: HorizontalScrollController
        private weak var observedScrollView: NSScrollView?
        private weak var observedDocumentView: NSView?
        private var tokens: [NSObjectProtocol] = []
        private var isSyncScheduled: Bool = false
        private weak var pendingAttachScrollView: NSScrollView?

        public init(controller: HorizontalScrollController) {
            self.controller = controller
        }

        deinit {
            for token in tokens {
                NotificationCenter.default.removeObserver(token)
            }
        }

        public func attachIfNeeded(from view: NSView) {
            guard let scrollView = Self.enclosingScrollView(for: view) else { return }
            let documentView = scrollView.documentView

            if observedScrollView === scrollView && observedDocumentView === documentView {
                scheduleDeferredSync(attach: nil)
                return
            }

            let isNewScrollView = observedScrollView !== scrollView
            clearObservers()
            observedScrollView = scrollView
            observedDocumentView = documentView

            let clipView = scrollView.contentView
            clipView.postsBoundsChangedNotifications = true
            clipView.postsFrameChangedNotifications = true
            documentView?.postsFrameChangedNotifications = true

            let center = NotificationCenter.default
            tokens.append(
                center.addObserver(
                    forName: NSView.boundsDidChangeNotification,
                    object: clipView,
                    queue: .main
                ) { [weak self] _ in
                    Task { @MainActor [weak self] in
                        self?.controller.syncFromScrollView()
                    }
                }
            )
            tokens.append(
                center.addObserver(
                    forName: NSView.frameDidChangeNotification,
                    object: clipView,
                    queue: .main
                ) { [weak self] _ in
                    Task { @MainActor [weak self] in
                        self?.controller.syncFromScrollView()
                    }
                }
            )
            if let documentView {
                tokens.append(
                    center.addObserver(
                        forName: NSView.frameDidChangeNotification,
                        object: documentView,
                        queue: .main
                    ) { [weak self] _ in
                        Task { @MainActor [weak self] in
                            self?.controller.syncFromScrollView()
                        }
                    }
                )
            }
            tokens.append(
                center.addObserver(
                    forName: NSScrollView.didLiveScrollNotification,
                    object: scrollView,
                    queue: .main
                ) { [weak self] _ in
                    Task { @MainActor [weak self] in
                        self?.controller.handleLiveScroll()
                    }
                }
            )

            scheduleDeferredSync(attach: isNewScrollView ? scrollView : nil)
        }

        /// Coalesces attach/update metric refreshes onto the next main-queue turn so `@Published`
        /// scroll properties are never mutated synchronously inside a SwiftUI view update pass.
        private func scheduleDeferredSync(attach scrollView: NSScrollView?) {
            if let scrollView {
                pendingAttachScrollView = scrollView
            }
            guard !isSyncScheduled else { return }
            isSyncScheduled = true
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.isSyncScheduled = false
                if let pending = self.pendingAttachScrollView {
                    self.pendingAttachScrollView = nil
                    self.controller.attach(scrollView: pending)
                } else {
                    self.controller.syncFromScrollView()
                }
            }
        }

        private func clearObservers() {
            for token in tokens {
                NotificationCenter.default.removeObserver(token)
            }
            tokens.removeAll()
        }

        private static func enclosingScrollView(for view: NSView) -> NSScrollView? {
            var cursor: NSView? = view.superview
            while let current = cursor {
                if let scrollView = current as? NSScrollView {
                    return scrollView
                }
                cursor = current.superview
            }
            return nil
        }
    }
}

/// Bottom-docked overlay horizontal scrollbar that sits inside the bottom padding strip below the
/// square paste cards, stays hidden at rest, and fades in while scrolling or hovering.
public struct HorizontalStripScrollbarView: View {
    @ObservedObject public var controller: HorizontalScrollController
    @State private var dragStartThumbOffset: CGFloat?

    public init(controller: HorizontalScrollController) {
        self.controller = controller
    }

    public var body: some View {
        GeometryReader { geo in
            let trackWidth = max(0, geo.size.width - HorizontalScrollbarMetrics.horizontalInset * 2)
            let metrics = HorizontalScrollbarMetrics(
                contentOffsetX: controller.contentOffsetX,
                viewportWidth: controller.viewportWidth,
                contentWidth: controller.contentWidth,
                trackWidth: trackWidth
            )
            let isVisible = metrics.isScrollable && (controller.isScrollbarVisible || controller.isHovered || controller.isDragging)
            let isActive = controller.isHovered || controller.isDragging
            let scrollPercent = metrics.maxScrollOffset > 0
                ? Int(round(min(max(controller.contentOffsetX / metrics.maxScrollOffset, 0), 1) * 100))
                : 0

            ZStack(alignment: .bottomLeading) {
                Color.clear

                if metrics.isScrollable {
                    RoundedRectangle(
                        cornerRadius: HorizontalScrollbarMetrics.cornerRadius,
                        style: .continuous
                    )
                    .fill(Color.primary.opacity(isActive ? 0.62 : 0.36))
                    .frame(
                        width: metrics.thumbWidth,
                        height: HorizontalScrollbarMetrics.thickness
                    )
                    .offset(x: HorizontalScrollbarMetrics.horizontalInset + metrics.thumbOffsetX)
                    .padding(.bottom, HorizontalScrollbarMetrics.bottomInset)
                    .opacity(isVisible ? 1 : 0)
                    .animation(.easeInOut(duration: isVisible ? 0.12 : 0.25), value: isVisible)
                }
            }
            .contentShape(Rectangle())
            .onHover { hovering in
                controller.setHovered(hovering)
            }
            .gesture(
                DragGesture(minimumDistance: 0)
                    .onChanged { value in
                        guard metrics.isScrollable else { return }
                        if dragStartThumbOffset == nil {
                            controller.setDragging(true)
                            let localStartX = value.startLocation.x - HorizontalScrollbarMetrics.horizontalInset
                            let thumbStart = metrics.thumbOffsetX
                            let thumbEnd = metrics.thumbOffsetX + metrics.thumbWidth
                            if localStartX >= thumbStart && localStartX <= thumbEnd {
                                dragStartThumbOffset = thumbStart
                            } else {
                                let centeredThumbOffset = localStartX - metrics.thumbWidth / 2
                                dragStartThumbOffset = centeredThumbOffset
                                let targetOffset = HorizontalScrollbarMetrics.contentOffsetX(
                                    forThumbOffsetX: centeredThumbOffset,
                                    thumbWidth: metrics.thumbWidth,
                                    trackWidth: trackWidth,
                                    maxScrollOffset: metrics.maxScrollOffset
                                )
                                controller.scrollTo(offsetX: targetOffset)
                                return
                            }
                        }

                        let startOffset = dragStartThumbOffset ?? metrics.thumbOffsetX
                        let nextThumbOffset = startOffset + value.translation.width
                        let targetOffset = HorizontalScrollbarMetrics.contentOffsetX(
                            forThumbOffsetX: nextThumbOffset,
                            thumbWidth: metrics.thumbWidth,
                            trackWidth: trackWidth,
                            maxScrollOffset: metrics.maxScrollOffset
                        )
                        controller.scrollTo(offsetX: targetOffset)
                    }
                    .onEnded { _ in
                        dragStartThumbOffset = nil
                        controller.setDragging(false)
                    }
            )
            .allowsHitTesting(metrics.isScrollable)
            .accessibilityElement(children: .ignore)
            .accessibilityIdentifier("ClipboardHistoryHorizontalScrollbar")
            .accessibilityLabel("Clipboard history scrollbar")
            .accessibilityValue("\(scrollPercent)%")
            .accessibilityAdjustableAction { direction in
                switch direction {
                case .increment:
                    controller.scrollByAccessibilityStep(increment: true)
                case .decrement:
                    controller.scrollByAccessibilityStep(increment: false)
                @unknown default:
                    break
                }
            }
            .accessibilityHidden(!metrics.isScrollable)
        }
        .frame(height: HorizontalScrollbarMetrics.hitAreaHeight)
    }
}
