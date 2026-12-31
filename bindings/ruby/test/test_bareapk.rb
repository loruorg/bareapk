# frozen_string_literal: true

# The tests use the built-in test app. Build it with `cargo build -p bareapk --all-features`.
require "minitest/autorun"
require "tmpdir"
require_relative "../lib/bareapk"

class TestBareAPK < Minitest::Test
  TARGET = File.join(ENV.fetch("CARGO_TARGET_DIR") { File.expand_path("../../../target", __dir__) }, "debug")
  SUFFIX = Gem.win_platform? ? ".exe" : ""

  def with_app
    Dir.mktmpdir do |folder|
      apk = File.join(folder, "test.apk")
      File.write(apk, "")
      options = {
        program: File.join(TARGET, "bareapk#{SUFFIX}"), data: folder, image: folder,
        arguments: ["--session-program", File.join(TARGET, "bareapk-test-session#{SUFFIX}")]
      }
      BareAPK.open(**options) { |runtime| yield runtime.start(apk, width: 720, height: 1280) }
    end
  end

  def test_input_and_views
    with_app do |app|
      app.tap("id=count")
      app.tap_at(100, 400)
      assert_equal "Taps: 2", app.wait_for("class=Button")[:text]
      app.type_text("guava", selector: "id=field")
      assert_equal "guava", app.find("id=field").first[:text]
    end
  end

  def test_the_rest
    with_app do |app|
      assert app.screenshot.start_with?("\x89PNG".b)
      # The width in the header of the file.
      assert_equal [64, 32], [app.icon(size: 64), app.icon(size: 64, shortcut: "new")].map { |png| png[16, 4].unpack1("N") }
      assert_equal "com.bareapk.test", app.info[:package]
      app.set_clipboard("copied")
      assert_equal "copied", app.get_clipboard
    end
  end

  def test_events_and_errors
    with_app do |app|
      error = assert_raises(BareAPK::Error) { app.wait_for("text=Nothing", timeout_ms: 50) }
      assert_equal "timeout", error.kind
      app.stop
      assert_equal %w[started activity log first_frame ended], app.each_event.map { |event| event[:event] }
    end
  end
end
