# frozen_string_literal: true

require "json"

module BareAPK
  # A request that failed. The kind is for programs: "not_found", "timeout", "ended" and others.
  class Error < StandardError
    attr_reader :kind

    def initialize(kind, message)
      super(message)
      @kind = kind
    end
  end

  # The `bareapk driver` process. It answers JSON lines, in any order.
  class Driver
    def initialize(command)
      @pipe = IO.popen(command, "r+b")
      @lock = Mutex.new
      @last = 0
      @waiting = {}
      @events = {}
      @closed = false
      @reader = Thread.new { read }
    rescue SystemCallError => e
      raise Error.new("not_found", "cannot start bareapk: #{e.message}. See https://bareapk.com/docs")
    end

    def events(app)
      @lock.synchronize { @events[app] ||= Queue.new }
    end

    def ask(method, params)
      answer = Queue.new
      @lock.synchronize do
        raise Error.new("ended", "the bareapk program has ended") if @closed

        @last += 1
        @waiting[@last] = answer
        @pipe.puts(JSON.generate(id: @last, method: method, params: params))
        @pipe.flush
      end
      message = answer.pop
      raise Error.new(message[:error][:kind], message[:error][:message]) if message[:error]

      message[:result]
    end

    def close
      @pipe.close_write
      @reader.join
      @pipe.close
    end

    private

    def read
      while (line = @pipe.gets)
        message = JSON.parse(line, symbolize_names: true)
        if message[:event]
          events(message[:app]) << message[:event]
        else
          @lock.synchronize { @waiting.delete(message[:id]) }&.push(message)
        end
      end
      @lock.synchronize do
        @closed = true
        ended = { error: { kind: "ended", message: "the bareapk program has ended" } }
        @waiting.each_value { |answer| answer << ended }
        @events.each_value { |events| events << nil }
      end
    end
  end
end
