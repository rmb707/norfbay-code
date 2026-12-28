import Foundation

/// Whether NB Code answers at an address.
enum Health: Equatable {
    case answers(version: String)
    case somethingElse
    case unreachable(String)

    private struct Answer: Decodable {
        let name: String
        let version: String
    }

    private static let session: URLSession = {
        let settings = URLSessionConfiguration.ephemeral
        settings.timeoutIntervalForRequest = 6
        return URLSession(configuration: settings)
    }()

    static func check(_ origin: String) async -> Health {
        guard let url = URL(string: "\(origin)/api/health") else { return .somethingElse }
        do {
            let (data, _) = try await session.data(from: url)
            guard let answer = try? JSONDecoder().decode(Answer.self, from: data), answer.name.hasPrefix("NB Code") else { return .somethingElse }
            return .answers(version: answer.version)
        } catch {
            return .unreachable(error.localizedDescription)
        }
    }

    var text: String {
        switch self {
        case .answers(let version): "NB Code \(version)"
        case .somethingElse: "NB Code isn’t running there"
        case .unreachable(let reason): reason
        }
    }

    var isGood: Bool { if case .answers = self { true } else { false } }
}
