# frozen_string_literal: true

require_relative "bareapk/driver"
require_relative "bareapk/generated"

# Runs and automates Android apps on macOS, Windows and Linux without an emulator.
#
#   BareAPK.open do |runtime|
#     app = runtime.start("notes.apk")
#     app.tap("text=New note")
#     app.type_text("Buy guavas")
#     File.binwrite("notes.png", app.screenshot)
#   end
module BareAPK
  # Opens a runtime. With a block it closes at the end of the block.
  def self.open(**options)
    runtime = Runtime.new(**options)
    return runtime unless block_given?

    begin
      yield runtime
    ensure
      runtime.close
    end
  end

  # Starts apps. Closing it stops all of them.
  class Runtime
    include Methods

    # @param program [String] the bareapk program, when it is not on the PATH
    # @param data [String] folder for profiles and platform files, in place of the one of the user
    # @param image [String] platform folder, in place of an installed one
    # @param arguments [Array<String>] more arguments for the program
    def initialize(program: "bareapk", data: nil, image: nil, arguments: [])
      command = [program, *arguments]
      command.push("--data", data) if data
      command.push("--image", image) if image
      @driver = Driver.new([*command, "driver"])
    end

    # Starts an app and returns when it answers. The options have the names of the driver: profile, width, height,
    # density, locale, time_zone, dark, proxy, offline, activity, window, splits.
    def start(apk, **options)
      App.new(@driver, @driver.ask("start", { apk: File.expand_path(apk), **options }.compact)[:id])
    end

    def close
      @driver.close
    end

    private

    def ask(method, **arguments, &on_event)
      result = @driver.ask(method, arguments.compact, &on_event)
      result.key?(:icon) ? result.merge(icon: result[:icon].unpack1("m")) : result
    end
  end

  # A running app.
  class App
    include Actions

    attr_reader :id

    def initialize(driver, id)
      @driver = driver
      @id = id
    end

    # Yields the events since the start, until the app ends.
    def each_event
      return enum_for(:each_event) unless block_given?

      events = @driver.events(id)
      while (event = events.pop)
        yield event
        break if event[:event] == "ended"
      end
    end

    # Lets the app save its state and ends it.
    def stop
      @driver.ask("stop", app: id)
      nil
    end

    private

    def act(action, **arguments)
      result = @driver.ask("act", app: id, action: action, arguments: arguments.compact)
      result.is_a?(Hash) && result.key?(:png) ? result[:png].unpack1("m") : result
    end
  end
end
