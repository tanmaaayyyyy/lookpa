# Homebrew cask template, filled at release: the Release workflow sets `version`
# and `sha256` (the SHA-256 of LookPa-macOS.dmg as listed in SHA256SUMS) and
# attaches the filled lookpa.rb to the release. The zero placeholder below
# never matches a real download, so an unfilled cask fails closed.
cask "lookpa" do
  version "0.0.0"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"

  url "https://github.com/unpublished.invalid/lookpa/releases/download/v#{version}/LookPa-macOS.dmg",
      verified: "github.com/unpublished.invalid/lookpa/"
  name "LookPa"
  desc "Open-source voice and screen agent that clicks and types in your apps"
  homepage "https://unpublished.invalid/"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on arch: :arm64
  depends_on macos: ">= :sonoma"

  app "LookPa.app"

  zap trash: [
    "~/.config/lookpa",
    "~/.lookpa",
    "~/Library/Application Support/LookPa",
    "~/Library/Logs/LookPa",
    "~/Library/Preferences/ai.lookpa.app.plist",
  ]

  caveats <<~EOS
    LookPa is not notarized yet. The first time you open it, macOS blocks it:
    open System Settings > Privacy & Security and click Open Anyway.
  EOS
end
