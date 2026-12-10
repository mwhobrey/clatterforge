# Homebrew formula template for Clatterforge CLI (update version, URLs, and sha256 on release).
class Clatterforge < Formula
  desc "Deterministic agent orchestration, multi-tier CLI routing, and verified execution"
  homepage "https://github.com/<owner>/clatterforge"
  version "0.2.1"
  license "Apache-2.0"

  on_macos do
    on_arm do
      url "https://github.com/<owner>/clatterforge/releases/download/v#{version}/clatterforge-cli-#{version}-aarch64-apple-darwin.tar.gz"
      sha256 "REPLACE_WITH_SHA256_AARCH64_DARWIN"
    end
    on_intel do
      url "https://github.com/<owner>/clatterforge/releases/download/v#{version}/clatterforge-cli-#{version}-x86_64-apple-darwin.tar.gz"
      sha256 "REPLACE_WITH_SHA256_X86_64_DARWIN"
    end
  end

  on_linux do
    on_intel do
      url "https://github.com/<owner>/clatterforge/releases/download/v#{version}/clatterforge-cli-#{version}-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "REPLACE_WITH_SHA256_X86_64_LINUX"
    end
  end

  def install
    bin.install "bin/clatterforge"
    bin.install_symlink "clatterforge" => "clforge"
    bin.install_symlink "clatterforge" => "clatter"

    generate_completions_from_executable(bin/"clatterforge", "completions")
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/clatterforge --version")
    assert_match "clforge", shell_output("#{bin}/clforge doctor --json")
    assert_match "clatter", shell_output("#{bin}/clatter --help")
  end
end
