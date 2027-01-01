// Compiled into FluidAudio beside TdtDecoderV3 by build.sh. The ordinary loop
// owns the real predictor. Only a complete, winning lookahead can replace it.
private final class TdtWalk {
    struct Node {
        var children: [Int: Int] = [:]
        var terminal = false
        var isCanonical = false
    }

    private var nodes = [Node()]
    private var prefix = 0
    private var prefixPieces = 0
    private let boundaries: Set<Int>
    private let starts: Set<Int>
    private let blank: Int
    private let vocabulary: [Int: String]
    private static let maxPieces = 48
    private static let floor = -4.0
    // Credit is capped per completed term, never multiplied by spelling length.
    private static let bonus = 3.0

    init?(_ terms: [CustomVocabularyTerm], vocabulary: [Int: String], blank: Int) {
        guard !terms.isEmpty else { return nil }
        self.blank = blank
        self.vocabulary = vocabulary
        var ids: [String: Int] = [:]
        var boundaries = Set<Int>()
        var starts = Set<Int>()
        for (id, raw) in vocabulary where id != blank && !raw.isEmpty && !raw.hasPrefix("<") {
            let piece = raw.hasPrefix(" ") ? "▁" + raw.dropFirst() : raw
            if piece.hasPrefix("▁") { starts.insert(id) }
            if let first = piece.first, !first.isLetter && !first.isNumber { boundaries.insert(id) }
            if piece != "▁" { ids[piece] = min(ids[piece] ?? id, id) }
        }
        self.boundaries = boundaries
        self.starts = starts
        guard let longest = ids.keys.map(\.count).max() else { return nil }
        var prefixes = ["": 0]
        for term in terms.prefix(500) {
            let word = term.text.trimmingCharacters(in: .whitespacesAndNewlines)
            guard word.count >= 3, word.utf8.count <= 200,
                word.rangeOfCharacter(from: .controlCharacters) == nil else { continue }
            let lower = word.lowercased()
            let variants = Set([word, lower, lower.prefix(1).uppercased() + lower.dropFirst(), lower.capitalized])
            for variant in variants {
                let text = variant.split(whereSeparator: \.isWhitespace).map { "▁" + $0 }.joined()
                add(Array(text), canonical: variant == word, ids: ids, longest: longest, prefixes: &prefixes)
            }
        }
        if nodes.count == 1 { return nil }
    }

    // Different piece sequences can spell the same prefix. Merge them at
    // character offsets so we can follow the acoustic split without listing
    // exponentially many paths. Only add edges that can finish the term.
    private func add(
        _ text: [Character], canonical: Bool, ids: [String: Int], longest: Int, prefixes: inout [String: Int]
    ) {
        guard !text.isEmpty else { return }
        var cost = Array(repeating: Self.maxPieces + 1, count: text.count + 1)
        var edges = Array(repeating: [(Int, Int)](), count: text.count)
        cost[text.count] = 0
        for start in text.indices.reversed() {
            for end in (start + 1)...min(text.count, start + longest) where cost[end] < Self.maxPieces {
                if let id = ids[String(text[start..<end])] {
                    edges[start].append((id, end))
                    cost[start] = min(cost[start], 1 + cost[end])
                }
            }
        }
        guard cost[0] <= Self.maxPieces else { return }
        var offsets = [0: 0]
        for start in text.indices {
            guard let node = offsets[start] else { continue }
            for (id, end) in edges[start] {
                let key = String(text[..<end])
                let child = prefixes[key] ?? nodes.count
                if child == nodes.count {
                    prefixes[key] = child
                    nodes.append(Node())
                }
                offsets[end] = child
                nodes[node].children[id] = child
                if end == text.count {
                    nodes[child].terminal = true
                    nodes[child].isCanonical = nodes[child].isCanonical || canonical
                }
            }
        }
    }

    func observe(_ token: Int) {
        if prefixPieces < Self.maxPieces, let next = nodes[prefix].children[token] {
            prefix = next
            prefixPieces += 1
        } else {
            prefix = nodes[0].children[token] ?? 0
            prefixPieces = prefix == 0 ? 0 : 1
        }
    }

    struct Step {
        let decision: TdtJointDecision
        let label: Int
        let duration: Int

        // Core ML exports the full softmax for the argmax and raw top-K logits,
        // but no duration probabilities. Recover full-vocabulary log P(token).
        func logP(_ token: Int) -> Double? {
            guard decision.probability > 0, decision.probability <= 1 else { return nil }
            let top = log(Double(decision.probability))
            if token == decision.token { return top }
            guard let ids = decision.topKIds, let logits = decision.topKLogits,
                let first = ids.firstIndex(of: decision.token), let index = ids.firstIndex(of: token)
            else { return nil }
            let score = top + Double(logits[index] - logits[first])
            return score.isFinite && score <= 0 ? score : nil
        }
    }

    private func candidate(_ step: Step, node: Int, fork: Bool, allowed: (Int) -> Bool) -> (Int, Int, Double)? {
        guard step.label != blank, step.decision.token != blank,
            let raw = vocabulary[step.label], !raw.hasPrefix("<"),
            let base = step.logP(step.label), let ids = step.decision.topKIds else { return nil }
        var best: (Int, Int, Double)?
        for id in ids {
            if fork && (id == step.label || starts.contains(id) != starts.contains(step.label)) { continue }
            guard let child = nodes[node].children[id] ?? (fork ? nodes[0].children[id] : nil),
                let score = step.logP(id), score >= Self.floor, score + Self.bonus > base,
                score > (best?.2 ?? -.infinity), allowed(id) else { continue }
            best = (id, child, score)
        }
        return best
    }

    struct Emission {
        let frame: Int
        let token: Int
        let duration: Int
        let confidence: Float
    }

    struct Branch {
        var state: TdtDecoderState
        var frame: Int
        var score = 0.0
        var emissions = [Emission]()
        var blanks = 0
        var isCanonical = false
    }

    // Compare both paths immediately BEFORE their next word/punctuation.
    // This includes every zero-duration continuation at that frame. A jump
    // across the endpoint is never interpolated or rounded back.
    func challenge(
        first: Step, frame: Int, end: Int, state: TdtDecoderState, remaining: Int,
        allowed: (Int) -> Bool,
        predict: (inout TdtDecoderState, Int) throws -> Void,
        joint: (TdtDecoderState, Int) throws -> Step
    ) throws -> Branch? {
        guard let alternative = candidate(first, node: prefix, fork: true, allowed: allowed) else { return nil }

        func follow(challenger: Bool, limit: Int) throws -> Branch? {
            // runDecoder uses h_in/c_in as output backings. A struct copy aliases
            // both; the deep initializer copies them and drops the stale projection.
            var branch = Branch(state: try TdtDecoderState(from: state), frame: frame)
            var node = prefix
            var plainNode: Int? = prefix
            let shared = nodes[prefix].children[alternative.0] == nil ? 0 : prefixPieces
            var step = first
            for index in 0..<(Self.maxPieces * 7 + 1) {
                try Task.checkCancellation()
                let token: Int
                let score: Double
                if step.label == blank {
                    guard branch.blanks < 6, let p = step.logP(blank) else { return nil }
                    branch.blanks += 1
                    token = blank
                    score = p
                } else if challenger, let pick = index == 0 ? alternative : candidate(
                    step, node: node, fork: false, allowed: allowed)
                {
                    (token, node, score) = pick
                } else if index > 0 && boundaries.contains(step.label) {
                    guard !challenger || nodes[node].terminal else { return nil }
                    branch.isCanonical = challenger ? nodes[node].isCanonical
                        : plainNode.map { nodes[$0].isCanonical } ?? false
                    return branch
                } else {
                    guard !challenger, let p = step.logP(step.label) else { return nil }
                    token = step.label
                    plainNode = plainNode.flatMap { nodes[$0].children[token] }
                        ?? (index == 0 ? nodes[0].children[token] : nil)
                    score = p
                }

                // Match FluidAudio's progress guard for repeated emissions.
                let repeated = branch.emissions.last?.frame == branch.frame
                let duration = max(step.duration, (token == blank || repeated) ? 1 : 0)
                branch.score += score
                if token != blank {
                    guard branch.emissions.count < min(Self.maxPieces - shared, remaining) else { return nil }
                    branch.blanks = 0
                    try predict(&branch.state, token)
                    branch.emissions.append(Emission(frame: branch.frame, token: token,
                        duration: duration, confidence: Float(exp(score))))
                }
                branch.frame += duration
                // Leave tail and pending-token flush entirely to FluidAudio.
                guard branch.frame <= limit, branch.frame < end else { return nil }
                step = try joint(branch.state, branch.frame)
            }
            return nil
        }

        guard let other = try follow(challenger: true, limit: end), other.frame > frame,
            let plain = try follow(challenger: false, limit: other.frame),
            plain.frame == other.frame, other.score + Self.bonus > plain.score else { return nil }
        // Equivalent token splits must not perturb the predictor downstream.
        func spelling(_ path: Branch) -> String {
            path.emissions.compactMap { vocabulary[$0.token] }.joined()
        }
        let proposed = spelling(other)
        let original = spelling(plain)
        guard !plain.isCanonical, proposed != original else { return nil }
        // Case variants help match speech, but only the saved spelling can
        // change the case of an otherwise correct word.
        guard other.isCanonical || proposed.lowercased() != original.lowercased() else { return nil }
        return other
    }
}
