// Where NB Code Screen starts. Each kind of work is a process of its own, see screen_helper.swift.

let arguments = Array(CommandLine.arguments.dropFirst())
if arguments.first == "--show" {
    ShowMain.run(arguments)
}
runScreenHelper(arguments)
