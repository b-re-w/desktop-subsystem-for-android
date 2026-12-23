import Foundation

/// One line of the memory page: what it is, what it is for, its size, and an app's icon.
public struct MemoryRow: Equatable, Hashable, Sendable {
    public var label: String
    public var detail: String
    public var size: String
    public var icon: Data?
}

/// A part of the memory as the page shows it: its sum, its largest rows, and the others once the
/// user asks for them.
public struct MemoryPartView: Equatable, Sendable, Identifiable {
    /// How many rows show until the user asks for the others.
    public static let largest = 3

    public var part: String
    public var title: String
    public var size: String
    public var rows: [MemoryRow]
    public var moreText: String?

    public var id: String { part }
    public var isApps: Bool { part == "apps" }
}

/// The Memory page: what Android and DSA hold of this Mac's memory, each page once, by app, by
/// service of Android's, by what the kernel uses it for and by program.
@MainActor
public final class MemoryViewModel: ObservableObject {
    private let service: DsaService
    private let text: TextSource
    private let stream: LogStream?

    @Published public private(set) var report: MemoryReport?
    @Published public private(set) var error: String?

    /// The parts whose every row shows.
    @Published private var opened: Set<String> = []

    /// The icon of each app on the page, empty for one that has none. An app is asked for once,
    /// when it first shows.
    @Published private var icons: [String: Data] = [:]

    public init(service: DsaService, text: TextSource, stream: LogStream? = nil) {
        self.service = service
        self.text = text
        self.stream = stream
    }

    public var total: String { Format.size(report?.totalKb ?? 0) }

    /// What the total is made of.
    public var split: String {
        guard let report else {
            return ""
        }
        guard let shared = report.sharedKb else {
            return text.format("Memory_SplitUnknown", Format.size(report.privateKb))
        }
        return text.format("Memory_Split", Format.size(report.privateKb), Format.size(shared))
    }

    public var hasFiles: Bool { (report?.filesKb ?? 0) > 0 }
    public var files: String { Format.size(report?.filesKb ?? 0) }

    /// Whether the report says nothing of the user's Android runs: the service, which runs for
    /// the whole Mac, does not count.
    public var notRunning: Bool {
        guard let report else {
            return false
        }
        return report.parts.flatMap(\.rows).allSatisfy { $0.about == "service" }
    }

    public var parts: [MemoryPartView] {
        (report?.parts ?? []).filter { !$0.rows.isEmpty }.map { part in
            let isOpen = opened.contains(part.part)
            let hidden = part.rows.count - MemoryPartView.largest
            return MemoryPartView(
                part: part.part, title: text.get("MemoryPart_\(part.part)"), size: Format.size(part.sizeKb),
                rows: part.rows.prefix(isOpen ? part.rows.count : MemoryPartView.largest).map(row),
                moreText: hidden <= 0 ? nil : isOpen ? text.get("Memory_Fewer") : text.format("Memory_More", hidden))
        }
    }

    /// Shows the other rows of a part, or only the largest again.
    public func toggle(_ part: String) {
        if opened.remove(part) == nil {
            opened.insert(part)
        }
    }

    private func row(_ use: MemoryUse) -> MemoryRow {
        // An app and a process nobody described have a name of their own.
        let described = !use.about.isEmpty
        var details: [String] = []
        switch use.presence {
        case "front": details.append(text.get("Memory_Front"))
        case "background": details.append(text.get("Memory_Background"))
        case "cached": details.append(text.get("Memory_Cached"))
        default: break
        }
        if described {
            details.append(word("MemoryRow_\(use.about)_Text", use.text))
        }
        if use.processes > 1 {
            details.append(text.format("Memory_Processes", use.processes))
        }
        return MemoryRow(label: described ? word("MemoryRow_\(use.about)", use.title) : use.title,
                         detail: details.joined(separator: " · "), size: Format.size(use.sizeKb),
                         icon: icons[use.package].flatMap { $0.isEmpty ? nil : $0 })
    }

    /// The text of `key`, or what dsa calls it for a thing this app does not know.
    private func word(_ key: String, _ english: String) -> String {
        let word = text.get(key)
        return word == key ? english : word
    }

    /// Reads the icons of the apps on the page that were not asked for yet, from the list the
    /// Apps page shows.
    private func readIcons() async {
        let missing = Set((report?.parts ?? []).flatMap(\.rows).map(\.package))
            .filter { !$0.isEmpty && icons[$0] == nil }
        guard !missing.isEmpty else {
            return
        }
        for package in missing {
            icons[package] = Data()
        }
        // The rows stand without their icons when Android cannot be asked.
        guard let list = try? await AppsService(cli: service.cli).listIfRunning() else {
            return
        }
        for app in list.apps where icons[app.package] != nil && !app.iconPng.isEmpty {
            icons[app.package] = app.iconPng
        }
    }

    /// Asks for a new report, for the page's Refresh button.
    public func refresh() async {
        do {
            report = try await service.memory()
            error = nil
            await readIcons()
        } catch {
            self.error = Format.problem(text, error)
        }
    }

    /// Shows each report `dsa memory --watch` says until the task is cancelled, which ends the
    /// process. The page runs it while it is seen (`LiveFollow`); it starts no process for a
    /// refresh and runs no timer of its own.
    public func follow() async {
        guard let stream else {
            return
        }
        do {
            for try await line in stream.lines(DsaService.memoryWatchArgs) {
                switch DsaService.parseMemoryLine(line) {
                case .memory(let now):
                    report = now
                    error = nil
                    await readIcons()
                case .error(let why):
                    error = Format.problem(text, DsaError(.refused, why))
                case .unreachable(let why):
                    error = Format.problem(text, DsaError(.serviceUnreachable, why))
                case nil:
                    break
                }
            }
            if !Task.isCancelled {
                error = Format.problem(text, DsaError(.serviceUnreachable, "dsa memory --watch ended"))
            }
        } catch {
            if !Task.isCancelled {
                self.error = Format.problem(text, error)
            }
        }
    }
}
