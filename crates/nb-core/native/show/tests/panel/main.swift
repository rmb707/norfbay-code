// Tests of the chat. `logic` needs no screen, `pictures <folder>` draws the chat into files, and `app` is the real program
// for client_test.py, with a drawing of its own and a window that nobody sees. It reads what to do from its input.

import AppKit

let words = Array(CommandLine.arguments.dropFirst())
MainActor.assumeIsolated {
    switch words.first {
    case "logic": testLogic()
    case "pictures": drawPictures(in: words[1])
    case "app": runApp(words)
    // The program asks a new process whether it may see the screen.
    case "check": print("screenRecording: false")
    default: fatalError("logic, pictures <folder> or app")
    }
}
