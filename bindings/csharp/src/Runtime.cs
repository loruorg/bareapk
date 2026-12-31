using System;
using System.Collections.Concurrent;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;
using System.Threading;
using System.Threading.Channels;
using System.Threading.Tasks;

namespace BareApk;

/// <summary>How to run the bareapk program.</summary>
public sealed record RuntimeOptions
{
    /// <summary>The program, when it is not on the PATH.</summary>
    public string Program { get; init; } = "bareapk";

    /// <summary>Folder for profiles and platform files, in place of the one of the user.</summary>
    public string? Data { get; init; }

    /// <summary>Platform folder, in place of an installed one.</summary>
    public string? Image { get; init; }

    /// <summary>More arguments for the program.</summary>
    public IReadOnlyList<string> Arguments { get; init; } = [];
}

/// <summary>Starts apps. Disposing it stops all of them.</summary>
public sealed partial class Runtime : IAsyncDisposable
{
    internal static readonly JsonSerializerOptions Json = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
    };

    private readonly Process process;
    private readonly Task reader;
    private readonly SemaphoreSlim writing = new(1);
    private readonly ConcurrentDictionary<long, TaskCompletionSource<JsonElement>> waiting = new();
    private readonly ConcurrentDictionary<long, IProgress<SetupEvent>> watching = new();
    private readonly ConcurrentDictionary<string, Channel<AppEvent>> events = new();
    private long last;
    private volatile bool closed;

    /// <summary>Starts the program.</summary>
    public Runtime(RuntimeOptions? options = null)
    {
        options ??= new RuntimeOptions();
        var start = new ProcessStartInfo(options.Program)
        {
            RedirectStandardInput = true,
            RedirectStandardOutput = true,
            UseShellExecute = false,
            CreateNoWindow = true,
            StandardInputEncoding = new UTF8Encoding(false),
            StandardOutputEncoding = Encoding.UTF8,
        };
        foreach (var argument in options.Arguments) start.ArgumentList.Add(argument);
        if (options.Data is not null) { start.ArgumentList.Add("--data"); start.ArgumentList.Add(options.Data); }
        if (options.Image is not null) { start.ArgumentList.Add("--image"); start.ArgumentList.Add(options.Image); }
        start.ArgumentList.Add("driver");
        try
        {
            process = Process.Start(start) ?? throw new BareApkException("not_found", "cannot start bareapk");
        }
        catch (Win32Exception error)
        {
            throw new BareApkException("not_found", $"cannot start bareapk: {error.Message}. See https://bareapk.com/docs");
        }
        reader = Task.Run(ReadAsync);
    }

    /// <summary>Starts an app and returns when it answers.</summary>
    public async Task<App> StartAsync(StartOptions options, CancellationToken cancellation = default)
    {
        var running = await AskAsync("start", options with { Apk = Path.GetFullPath(options.Apk) }, cancellation);
        return new App(this, running.GetProperty("id").GetString()!);
    }

    internal Channel<AppEvent> Events(string app) => events.GetOrAdd(app, _ => Channel.CreateUnbounded<AppEvent>());

    private async Task<T> ActAsync<T>(string method, Dictionary<string, object?> arguments, CancellationToken cancellation, IProgress<SetupEvent>? progress = null)
    {
        var given = arguments.Where(argument => argument.Value is not null).ToDictionary(argument => argument.Key, argument => argument.Value);
        try
        {
            return (await AskAsync(method, given, cancellation, progress)).Deserialize<T>(Json)!;
        }
        catch (OperationCanceledException) when (method == "setup")
        {
            await CancelSetupAsync(CancellationToken.None);
            throw;
        }
    }

    // The result has one field.
    private async Task<bool> FlagAsync(string method, Dictionary<string, object?> arguments, CancellationToken cancellation) =>
        (await AskAsync(method, arguments, cancellation)).EnumerateObject().First().Value.GetBoolean();

    internal async Task<JsonElement> AskAsync(string method, object parameters, CancellationToken cancellation, IProgress<SetupEvent>? progress = null)
    {
        var id = Interlocked.Increment(ref last);
        if (progress is not null) watching[id] = progress;
        var answer = new TaskCompletionSource<JsonElement>(TaskCreationOptions.RunContinuationsAsynchronously);
        waiting[id] = answer;
        if (closed) End();
        var line = JsonSerializer.Serialize(new Dictionary<string, object> { ["id"] = id, ["method"] = method, ["params"] = parameters }, Json);
        await writing.WaitAsync(cancellation);
        try
        {
            await process.StandardInput.WriteLineAsync(line.AsMemory(), cancellation);
            await process.StandardInput.FlushAsync(cancellation);
        }
        catch (Exception error) when (error is IOException or ObjectDisposedException)
        {
            End();
        }
        finally
        {
            writing.Release();
        }
        try
        {
            return await answer.Task.WaitAsync(cancellation);
        }
        finally
        {
            watching.TryRemove(id, out _);
        }
    }

    private void End()
    {
        foreach (var id in waiting.Keys)
        {
            if (waiting.TryRemove(id, out var answer)) answer.TrySetException(new BareApkException("ended", "the bareapk program has ended"));
        }
    }

    private async Task ReadAsync()
    {
        while (await process.StandardOutput.ReadLineAsync() is { } line)
        {
            using var document = JsonDocument.Parse(line);
            var message = document.RootElement.Clone();
            if (message.TryGetProperty("request", out var request))
            {
                Report(request.GetInt64(), message.GetProperty("event"));
                continue;
            }
            if (message.TryGetProperty("event", out var happened))
            {
                Events(message.GetProperty("app").GetString()!).Writer.TryWrite(new AppEvent(happened.GetProperty("event").GetString()!, happened));
                continue;
            }
            if (message.GetProperty("id").ValueKind != JsonValueKind.Number) continue;
            if (!waiting.TryRemove(message.GetProperty("id").GetInt64(), out var answer)) continue;
            if (message.TryGetProperty("error", out var error))
            {
                answer.TrySetException(new BareApkException(error.GetProperty("kind").GetString()!, error.GetProperty("message").GetString()!));
            }
            else
            {
                answer.TrySetResult(message.GetProperty("result"));
            }
        }
        closed = true;
        End();
        foreach (var channel in events.Values) channel.Writer.TryComplete();
    }

    private void Report(long id, JsonElement happened)
    {
        if (!watching.TryGetValue(id, out var progress)) return;
        try
        {
            progress.Report(happened.Deserialize<SetupEvent>(Json)!);
        }
        catch (Exception error)
        {
            // A mistake in the code of the caller belongs to the caller. The other requests go on.
            if (waiting.TryRemove(id, out var answer)) answer.TrySetException(error);
        }
    }

    /// <summary>Stops all apps and the program.</summary>
    public async ValueTask DisposeAsync()
    {
        process.StandardInput.Close();
        await reader;
        await process.WaitForExitAsync();
        process.Dispose();
        writing.Dispose();
    }
}
