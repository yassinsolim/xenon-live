// "Achievement unlocked", for a game that has a SwiftUI view over its picture:
//
//     GameView().achievementToasts(toasts)
//
//     live.onEvent = { event in
//         if case .achievements(let unlocks) = event { toasts.show(unlocks) }
//     }
import SwiftUI

/// The toasts that wait, and the one that is shown. Use it on the main thread.
public final class AchievementToasts: ObservableObject {
    @Published public private(set) var current: UnlockedAchievement?
    private var waiting: [UnlockedAchievement] = []
    private let seconds: Double

    public init(seconds: Double = 5) {
        self.seconds = seconds
    }

    public func show(_ unlocks: Unlocks) {
        waiting += unlocks.unlocked
        if current == nil {
            next()
        }
    }

    private func next() {
        current = waiting.isEmpty ? nil : waiting.removeFirst()
        if current != nil {
            DispatchQueue.main.asyncAfter(deadline: .now() + seconds) { [weak self] in self?.next() }
        }
    }
}

public struct AchievementToast: View {
    private let achievement: UnlockedAchievement

    public init(_ achievement: UnlockedAchievement) {
        self.achievement = achievement
    }

    /// As it says on the toast.
    static func line(_ achievement: UnlockedAchievement) -> String {
        "\(achievement.gamerscore) G - \(achievement.name ?? "Achievement \(achievement.id)")"
    }

    public var body: some View {
        HStack(spacing: 12) {
            Image(systemName: "trophy.fill")
                .font(.title2)
                .foregroundColor(.black)
                .frame(width: 44, height: 44)
                .background(Circle().fill(Color(red: 0.61, green: 0.85, blue: 0.18)))
            VStack(alignment: .leading, spacing: 2) {
                Text("Achievement unlocked").font(.headline)
                Text(AchievementToast.line(achievement)).font(.subheadline).lineLimit(1)
            }
            .foregroundColor(.white)
        }
        .padding(.vertical, 8)
        .padding(.leading, 8)
        .padding(.trailing, 24)
        .background(Capsule().fill(Color.black.opacity(0.85)))
        .accessibilityElement(children: .combine)
    }
}

private struct ToastOverlay: ViewModifier {
    @ObservedObject var toasts: AchievementToasts

    func body(content: Content) -> some View {
        content.overlay(alignment: .bottom) {
            ZStack {
                if let achievement = toasts.current {
                    AchievementToast(achievement)
                        .padding(.bottom, 32)
                        .transition(.move(edge: .bottom).combined(with: .opacity))
                }
            }
            .animation(.spring(), value: toasts.current)
            .allowsHitTesting(false) // the game's touches go through
        }
    }
}

extension View {
    public func achievementToasts(_ toasts: AchievementToasts) -> some View {
        modifier(ToastOverlay(toasts: toasts))
    }
}
