# frozen_string_literal: true

# The tests use the built-in test app. Build it with `cargo build -p bareapk --all-features`.
require "fileutils"
require "json"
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
      BareAPK.open(**options(folder), image: folder) { |runtime| yield runtime.start(apk, width: 720, height: 1280), runtime }
    end
  end

  def options(folder)
    {
      program: File.join(TARGET, "bareapk#{SUFFIX}"), data: folder,
      arguments: ["--session-program", File.join(TARGET, "bareapk-test-session#{SUFFIX}")]
    }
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

  def test_what_needs_no_app
    with_app do |_, runtime|
      status = runtime.platform(abi: "x86_64")
      assert_equal [false, "missing"], status.values_at(:installed, :reason)
      refute runtime.cancel_setup
      refute runtime.forget("/no/such.apk")
      [-> { runtime.inspect_apk("/no/such.apk", icon_size: 48) }, -> { runtime.setup(false) }].each do |call|
        assert_equal "invalid_request", assert_raises(BareAPK::Error, &call).kind
      end
    end
  end

  def test_events_of_a_setup
    Dir.mktmpdir do |folder|
      # A platform without files is enough for a setup that finds nothing to do.
      place = File.join(folder, "platforms/android-34")
      FileUtils.mkdir_p(place)
      info = { version: 1, rules: 1000, api: 34, release: "14", abis: ["arm64-v8a"] }
      File.write(File.join(place, "image.json"), JSON.generate(info))
      # On a Mac, a setup also looks for Vulkan.
      FileUtils.mkdir_p(File.join(folder, "vulkan"))
      FileUtils.touch(File.join(folder, "vulkan/libMoltenVK.dylib"))
      BareAPK.open(**options(folder)) do |runtime|
        kinds = []
        status = runtime.setup(true, browser: false) { |event| kinds << event[:event] }
        assert_equal %w[prepare finished], kinds
        assert_equal [true, 34, 0], status.values_at(:installed, :api, :download_size)
      end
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

  def test_a_driver_that_dies_leaves_no_process
    Dir.mktmpdir do |folder|
      BareAPK.open(**options(folder)) do |runtime|
        driver = runtime.instance_variable_get(:@driver)
        number = driver.instance_variable_get(:@pipe).pid
        Process.kill(:KILL, number)
        refute_nil driver.instance_variable_get(:@reader).join(20)
        # Somebody has waited for it already.
        assert_raises(Errno::ECHILD) { Process.wait(number) }
      end
    end
  end
end
