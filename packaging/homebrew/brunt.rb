# Homebrew formula template for brunt releases.
# Update `version` and each `sha256` from the GitHub Release `SHA256SUMS.txt`
# when publishing to a tap repository (e.g. `homebrew-tap/Formula/brunt.rb`).
class Brunt < Formula
  desc "Load test Bruno (OpenCollection YAML) collections from the terminal"
  homepage "https://github.com/clairebennett0822/brunt"
  version "0.1.0"
  license any_of: ["MIT", "Apache-2.0"]

  on_macos do
    on_arm do
      url "https://github.com/clairebennett0822/brunt/releases/download/v#{version}/brunt-v#{version}-aarch64-apple-darwin.tar.gz"
      sha256 "REPLACE_WITH_SHA256_AARCH64_APPLE_DARWIN"
    end

    on_intel do
      url "https://github.com/clairebennett0822/brunt/releases/download/v#{version}/brunt-v#{version}-x86_64-apple-darwin.tar.gz"
      sha256 "REPLACE_WITH_SHA256_X86_64_APPLE_DARWIN"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/clairebennett0822/brunt/releases/download/v#{version}/brunt-v#{version}-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "REPLACE_WITH_SHA256_X86_64_UNKNOWN_LINUX_GNU"
    end
  end

  def install
    bin.install "brunt"
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/brunt --version")
  end
end
