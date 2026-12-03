# Homebrew formula for Druzhe. Lives in the tap repo (turman17/homebrew-druzhe) as Formula/druzhe.rb;
# the release workflow renders this file with the tag's version and source sha256 and attaches it to
# the GitHub release. Builds from source; the dashboard is prebuilt (webui/dist is committed).
class Druzhe < Formula
  desc "Browser agent for your own logged-in Chrome, driven by Claude, Codex or Gemini"
  homepage "https://github.com/turman17/browser-agent"
  url "https://github.com/turman17/browser-agent/archive/refs/tags/v0.1.0.tar.gz"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"
  license "Apache-2.0"
  head "https://github.com/turman17/browser-agent.git", branch: "main"

  depends_on "rust" => :build

  def install
    # One package, two binaries: `druzhe` and the old name `bagent`.
    system "cargo", "install", *std_cargo_args(path: "crates/cli")
  end

  def caveats
    <<~EOS
      Register Druzhe with Claude, Codex and Gemini and install the Chrome native host:
        druzhe connect
      Then add the Druzhe extension to Chrome.
    EOS
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/druzhe --version")
    assert_match version.to_s, shell_output("#{bin}/bagent --version")
  end
end
