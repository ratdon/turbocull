class Turbocull < Formula
  desc "Desktop photo culler for embedded RAW previews, JPEG, and HEIF"
  homepage "https://github.com/ratdon/TurboCull"
  license any_of: ["Unlicense", "MIT", "Apache-2.0"]
  head "https://github.com/ratdon/TurboCull.git", branch: "main"

  depends_on :macos
  depends_on "pkgconf" => :build
  depends_on "rust" => :build
  depends_on "jpeg-turbo"
  depends_on "libheif"

  def fetch
    system "cargo", "fetch", "--locked"
  end

  def install
    system "cargo", "build", "--release", "--frozen", "-p", "turbocull_egui", "--bin", "turbocull"
    libexec.install "target/release/turbocull"
    (bin/"turbocull").write_env_script libexec/"turbocull",
                                      TURBOCULL_LIBHEIF: Formula["libheif"].opt_lib/"libheif.dylib"
  end

  test do
    assert_match(/^TurboCull \d+\.\d+\.\d+/, shell_output("#{bin}/turbocull --version"))
  end
end
