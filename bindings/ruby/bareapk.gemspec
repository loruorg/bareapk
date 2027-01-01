# frozen_string_literal: true

Gem::Specification.new do |spec|
  spec.name = "bareapk"
  spec.version = "0.1.10"
  spec.authors = ["The BareAPK authors"]
  spec.summary = "Run and automate Android apps on macOS, Windows and Linux without an emulator."
  spec.homepage = "https://bareapk.com"
  spec.license = "Apache-2.0"
  spec.required_ruby_version = ">= 2.6"
  spec.files = Dir["lib/**/*.rb"] + ["README.md", "LICENSE"]
  spec.metadata = {
    "source_code_uri" => "https://github.com/loruorg/bareapk",
    "documentation_uri" => "https://bareapk.com/docs",
    "bug_tracker_uri" => "https://github.com/loruorg/bareapk/issues",
    "rubygems_mfa_required" => "true"
  }
end
