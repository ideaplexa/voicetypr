
public enum TdtWalkHarness {
    public static func run() throws -> Bool {
        let vocab = [0: "▁", 1: "ion", 2: " ax", 3: " axion", 4: " other", 5: " next",
                     6: "<0xA1>", 7: "x", 8: "<blk>", 9: "▁axiom", 10: "z",
                     11: " Slack", 12: " slack", 13: " CUDA", 14: " Cuda", 15: " cuda"]
        let blank = 8
        func trie(_ names: [String]) -> TdtWalk? {
            TdtWalk(names.map { CustomVocabularyTerm(text: $0) }, vocabulary: vocab, blank: blank)
        }
        guard trie([]) == nil, trie(["ion"]) == nil, trie(["ax<0xA1>"]) == nil,
            trie(["ax" + String(repeating: "z", count: 48)]) == nil,
            trie(["ax" + String(repeating: "z", count: 47)]) != nil,
            let walk = trie(["axion"]), let single = trie(["axiom"]) else { return false }

        func step(_ label: Int, _ duration: Int, alternative: Int = 2,
                  probability: Float = 0.6, gap: Float = 1) -> TdtWalk.Step {
            let decision = TdtJointDecision(token: label, probability: probability, durationBin: duration,
                topKIds: [label, alternative], topKLogits: [0, -gap])
            return .init(decision: decision, label: label, duration: duration)
        }
        let state = try TdtDecoderState()
        state.hiddenState[0] = 37
        state.cellState[0] = 42
        let boundary = step(5, 1)
        let first = step(4, 1)
        var calls = 0
        func trial(_ search: TdtWalk, _ start: TdtWalk.Step, _ second: TdtWalk.Step,
                   plain: TdtWalk.Step? = nil, tail: TdtWalk.Step? = nil) throws -> TdtWalk.Branch? {
            try search.challenge(first: start, frame: 0, end: 20, state: state, remaining: 48,
                allowed: { _ in true },
                predict: { copy, id in
                    calls += 1
                    copy.hiddenState[0] = NSNumber(value: id)
                    copy.cellState[0] = 0
                },
                joint: { copy, _ in
                    switch copy.hiddenState[0].intValue {
                    case 4: return plain ?? boundary
                    case 2, 9: return second
                    default: return tail ?? boundary
                    }
                })
        }
        // A weak absolute probability can still be within the relative bonus.
        guard try trial(walk, step(blank, 1), boundary) == nil,
            try trial(walk, step(4, 1, probability: 0.04), boundary) == nil,
            calls == 0 else { return false }
        guard try trial(walk, first, boundary) == nil, calls == 1,
            state.hiddenState[0].intValue == 37, state.cellState[0].intValue == 42,
            try trial(walk, first, step(1, 0), tail: step(6, 1)) == nil,
            try trial(walk, step(3, 1), step(1, 0)) == nil,
            try trial(walk, first, step(1, 1), plain: step(7, 2)) == nil,
            try trial(walk, first, step(1, 2), plain: step(7, 1)) == nil,
            try trial(walk, first, step(1, 0, probability: 0.02)) == nil,
            try trial(single, step(4, 0, alternative: 9), boundary) == nil,
            try trial(walk, first, step(blank, 1)) == nil else { return false }
        // A repeated endpoint includes the final zero-duration piece on BOTH
        // paths. Stopping at the first matching frame would miss its cost.
        guard let winner = try trial(walk, first, step(1, 0, probability: 0.03),
                                    plain: step(7, 0, probability: 0.04)),
            winner.frame == 1, winner.emissions.map(\.token) == [2, 1],
            winner.state.hiddenState[0].intValue == 1,
            state.hiddenState[0].intValue == 37, state.cellState[0].intValue == 42,
            try trial(walk, step(4, 0), step(1, 0), plain: step(7, 0))?.frame == 1
        else { return false }
        guard let names = trie(["Slack", "CUDA"]),
            try trial(names, step(11, 1, alternative: 12), boundary) == nil,
            try trial(names, step(13, 1, alternative: 14), boundary) == nil,
            try trial(names, step(15, 1, alternative: 14), boundary) == nil,
            try trial(names, step(12, 1, alternative: 11), boundary)?.emissions.first?.token == 11,
            try trial(names, step(14, 1, alternative: 13), boundary)?.emissions.first?.token == 13
        else { return false }
        return true
    }
}
