# For the tap rmb707/homebrew-tap. scripts/package-release.py writes version and checksum into a copy.
cask "nb-code" do
  version "@VERSION@"
  sha256 "@SHA256_MACOS_DMG@"

  url "@RELEASES@/v#{version}/NB-Code-macos-arm64.dmg"
  name "NB Code"
  desc "Desktop workspace for coding agents"
  homepage "https://github.com/rmb707/norfbay-code"

  livecheck do
    url :url
    strategy :github_latest
  end

  # The app also updates itself.
  auto_updates true
  depends_on arch: :arm64
  depends_on macos: :ventura

  app "NB Code.app"
  # The command line tool. Not under the name `nb`: another program that has it would stop the whole install.
  command_wrapper "nb-code", executable: "#{appdir}/NB Code.app/Contents/MacOS/nbd", args: ["cli"]

  uninstall quit: "com.norfbay.nbcode"

  # ~/.nb-code is not listed, and must not be: it holds people's conversations.
  zap trash: [
    "~/Library/Application Support/com.norfbay.nbcode",
    "~/Library/Caches/com.norfbay.nbcode",
    "~/Library/Preferences/com.norfbay.nbcode.plist",
    "~/Library/Saved Application State/com.norfbay.nbcode.savedState",
    "~/Library/WebKit/com.norfbay.nbcode",
  ]
end
