using System;
using System.IO;
using System.Linq;
using System.Runtime.CompilerServices;
using System.Threading.Tasks;
using Xunit;

namespace BareApk.Tests;

/// <summary>The tests use the built-in test app. Build it with `cargo build -p bareapk --all-features`.</summary>
public sealed class BareApkTests : IAsyncLifetime
{
    private readonly string folder = Directory.CreateTempSubdirectory("bareapk-").FullName;
    private Runtime runtime = null!;
    private App app = null!;

    private static string Here([CallerFilePath] string path = "") => Path.GetDirectoryName(path)!;

    public async Task InitializeAsync()
    {
        var apk = Path.Combine(folder, "test.apk");
        await File.WriteAllTextAsync(apk, "");
        runtime = new Runtime(Options(folder) with { Image = folder });
        app = await runtime.StartAsync(new StartOptions { Apk = apk, Width = 720, Height = 1280 });
    }

    private static RuntimeOptions Options(string data)
    {
        var suffix = OperatingSystem.IsWindows() ? ".exe" : "";
        var target = Path.Combine(Environment.GetEnvironmentVariable("CARGO_TARGET_DIR") ?? Path.Combine(Here(), "../../../target"), "debug");
        return new RuntimeOptions
        {
            Program = Path.Combine(target, "bareapk" + suffix),
            Data = data,
            Arguments = ["--session-program", Path.Combine(target, "bareapk-test-session" + suffix)],
        };
    }

    public async Task DisposeAsync()
    {
        await runtime.DisposeAsync();
        Directory.Delete(folder, true);
    }

    [Fact]
    public async Task InputAndViews()
    {
        await app.TapAsync("id=count");
        await app.TapAtAsync(100, 400);
        Assert.Equal("Taps: 2", (await app.WaitForAsync("class=Button")).Text);
        await app.TypeTextAsync("guava", selector: "id=field");
        Assert.Equal("guava", (await app.FindAsync("id=field"))[0].Text);
        await app.SwipeAsync(new Point(10, 10), new Point(10, 200), durationMs: 20);
    }

    [Fact]
    public async Task TheRest()
    {
        Assert.Equal(0x89, (await app.ScreenshotAsync())[0]);
        // The last byte of the width in the header of the file.
        Assert.Equal(64, (await app.IconAsync(size: 64))[19]);
        Assert.Equal(32, (await app.IconAsync(size: 64, shortcut: "new"))[19]);
        Assert.Equal("com.bareapk.test", (await app.InfoAsync()).Package);
        await app.SetClipboardAsync("copied");
        Assert.Equal("copied", await app.GetClipboardAsync());
    }

    [Fact]
    public async Task WhatNeedsNoApp()
    {
        var status = await runtime.PlatformAsync(abi: "x86_64");
        Assert.Equal((false, "missing"), (status.Installed, status.Reason));
        Assert.False(await runtime.CancelSetupAsync());
        Assert.False(await runtime.ForgetAsync("/no/such.apk"));
        var inspected = await Assert.ThrowsAsync<BareApkException>(() => runtime.InspectAsync("/no/such.apk", iconSize: 48));
        var refused = await Assert.ThrowsAsync<BareApkException>(() => runtime.SetupAsync(false));
        Assert.Equal(("invalid_request", "invalid_request"), (inspected.Kind, refused.Kind));
    }

    private sealed class Notes : IProgress<SetupEvent>
    {
        public System.Collections.Generic.List<string> Kinds { get; } = [];

        public void Report(SetupEvent value) => Kinds.Add(value.Kind);
    }

    [Fact]
    public async Task EventsOfASetup()
    {
        // A platform without files is enough for a setup that finds nothing to do.
        var data = Path.Combine(folder, "data");
        var place = Directory.CreateDirectory(Path.Combine(data, "platforms", "android-34")).FullName;
        await File.WriteAllTextAsync(Path.Combine(place, "image.json"), """{"version":1,"rules":1000,"api":34,"release":"14","abis":["arm64-v8a"]}""");
        // On a Mac, a setup also looks for Vulkan.
        Directory.CreateDirectory(Path.Combine(data, "vulkan"));
        await File.WriteAllTextAsync(Path.Combine(data, "vulkan", "libMoltenVK.dylib"), "");
        await using var own = new Runtime(Options(data));
        var notes = new Notes();
        var status = await own.SetupAsync(true, browser: false, progress: notes);
        Assert.Equal(["prepare", "finished"], notes.Kinds);
        Assert.Equal((true, 34, 0L), (status.Installed, status.Api, status.DownloadSize));
    }

    [Fact]
    public async Task EventsAndErrors()
    {
        var error = await Assert.ThrowsAsync<BareApkException>(() => app.WaitForAsync("text=Nothing", timeoutMs: 50));
        Assert.Equal("timeout", error.Kind);
        await app.StopAsync();
        var kinds = new System.Collections.Generic.List<string>();
        await foreach (var happened in app.EventsAsync()) kinds.Add(happened.Kind);
        Assert.Equal(["started", "activity", "log", "first_frame", "ended"], kinds);
    }
}
