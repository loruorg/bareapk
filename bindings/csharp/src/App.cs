using System;
using System.Collections.Generic;
using System.Linq;
using System.Runtime.CompilerServices;
using System.Text.Json;
using System.Threading;
using System.Threading.Tasks;

namespace BareApk;

/// <summary>A running app. Disposing it stops it.</summary>
public sealed partial class App : IAsyncDisposable
{
    private readonly Runtime runtime;

    internal App(Runtime runtime, string id)
    {
        this.runtime = runtime;
        Id = id;
    }

    /// <summary>Number of the app.</summary>
    public string Id { get; }

    /// <summary>Events since the start, until the app ends.</summary>
    public async IAsyncEnumerable<AppEvent> EventsAsync([EnumeratorCancellation] CancellationToken cancellation = default)
    {
        await foreach (var happened in runtime.Events(Id).Reader.ReadAllAsync(cancellation))
        {
            yield return happened;
            if (happened.Kind == "ended") yield break;
        }
    }

    /// <summary>Lets the app save its state and ends it.</summary>
    public Task StopAsync(CancellationToken cancellation = default) =>
        runtime.AskAsync("stop", new Dictionary<string, object> { ["app"] = Id }, cancellation);

    public async ValueTask DisposeAsync()
    {
        var running = await runtime.AskAsync("list", new Dictionary<string, object>(), default);
        if (running.EnumerateArray().Any(app => app.GetProperty("id").GetString() == Id)) await StopAsync();
    }

    private Task<JsonElement> SendAsync(string action, Dictionary<string, object?> arguments, CancellationToken cancellation)
    {
        var given = arguments.Where(argument => argument.Value is not null).ToDictionary(argument => argument.Key, argument => argument.Value);
        return runtime.AskAsync("act", new Dictionary<string, object> { ["app"] = Id, ["action"] = action, ["arguments"] = given }, cancellation);
    }

    private Task ActAsync(string action, Dictionary<string, object?> arguments, CancellationToken cancellation) =>
        SendAsync(action, arguments, cancellation);

    private async Task<T> ActAsync<T>(string action, Dictionary<string, object?> arguments, CancellationToken cancellation) =>
        (await SendAsync(action, arguments, cancellation)).Deserialize<T>(Runtime.Json)!;

    private async Task<byte[]> PictureAsync(string action, Dictionary<string, object?> arguments, CancellationToken cancellation) =>
        (await SendAsync(action, arguments, cancellation)).GetProperty("png").GetBytesFromBase64();

    private async Task<string?> TextAsync(string action, Dictionary<string, object?> arguments, CancellationToken cancellation) =>
        (await SendAsync(action, arguments, cancellation)).GetProperty("text").GetString();
}
