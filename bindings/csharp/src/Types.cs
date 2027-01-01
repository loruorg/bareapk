using System;
using System.Collections.Generic;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace BareApk;

/// <summary>A place on the screen: pixels from the left and from the top.</summary>
[JsonConverter(typeof(PointConverter))]
public readonly record struct Point(double X, double Y);

internal sealed class PointConverter : JsonConverter<Point>
{
    public override Point Read(ref Utf8JsonReader reader, Type type, JsonSerializerOptions options)
    {
        var values = JsonSerializer.Deserialize<double[]>(ref reader, options);
        return values is [var x, var y] ? new Point(x, y) : throw new JsonException("a point has two numbers");
    }

    public override void Write(Utf8JsonWriter writer, Point value, JsonSerializerOptions options)
    {
        writer.WriteStartArray();
        writer.WriteNumberValue(value.X);
        writer.WriteNumberValue(value.Y);
        writer.WriteEndArray();
    }
}

/// <summary>A rectangle in pixels of the screen.</summary>
public sealed record Bounds(int Left, int Top, int Right, int Bottom);

/// <summary>A view on the screen.</summary>
public sealed record View
{
    public required string Class { get; init; }
    public required Bounds Bounds { get; init; }
    public string? Id { get; init; }
    public string? Text { get; init; }
    public string? Hint { get; init; }
    public string? Description { get; init; }
    public bool Clickable { get; init; }
    public bool Focusable { get; init; }
    public bool Focused { get; init; }
    public bool Enabled { get; init; }
    public bool Checkable { get; init; }
    public bool Checked { get; init; }
    public bool Selected { get; init; }
    public bool Scrollable { get; init; }
    public bool Editable { get; init; }
    public bool Password { get; init; }
    public IReadOnlyList<View> Children { get; init; } = [];
}

/// <summary>State of an app. <c>Adb</c> is the address for <c>adb connect</c>, if the app was started with a port for it. <c>StartImage</c> says that the app began with the start image of the platform, which makes its start faster. <c>AppImage</c> says that it got its classes from the image that an earlier start of it left. <c>IsSecure</c> says that the app wants no pictures of what is on its screen now.</summary>
public sealed record Info(
    string Package,
    string Label,
    string VersionName,
    long VersionCode,
    string? Activity,
    int Width,
    int Height,
    int Density,
    string Orientation,
    bool Paused,
    string? Abi,
    int ApiLevel,
    string? Adb,
    IReadOnlyList<OpenPort> OpenPorts,
    bool StartImage,
    bool AppImage,
    bool IsSecure = false);

/// <summary>A server of an app. It has another port on the computer when a program had that of the app already.</summary>
public sealed record OpenPort(int App, int Computer);

/// <summary>What an app uses. SoundGaps is how often the sound broke off and went on, because the app or this computer was late.</summary>
public sealed record Stats(long MemoryBytes, long ResidentBytes, long JavaHeapBytes, long CpuMs, long UptimeMs, long Frames, long JankyFrames, int Threads, long SoundGaps = 0);

/// <summary>A notification of an app.</summary>
public sealed record Notification(int Id, string? Tag, string? Channel, string Title, string Text, IReadOnlyList<string> Actions, bool Ongoing);

/// <summary>Something that an app offers to open from outside. The long label is for a place with more room.</summary>
public sealed record Shortcut(string Id, string Label, string? LongLabel);

/// <summary>A line of the log.</summary>
public sealed record LogLine(long TimeMs, string Level, string Tag, string Message, int Thread);

/// <summary>Exit code and output of a shell command.</summary>
public sealed record ShellResult(int Code, string Output);

/// <summary>
/// Something that happened in an app. The kind is started, first_frame, activity, log, toast, notifications, shortcuts, open_url,
/// open_ports, install_app, resized, not_responding or ended.
/// </summary>
public sealed record AppEvent(string Kind, JsonElement Fields);

/// <summary>
/// What an APK file is. The ABIs are the processors that its machine code is for, and are empty when it has none. The icon is a
/// PNG file. It is null without a size, and when the resources are not enough to draw it. The signers are the SHA-256 of each
/// signing certificate, and empty without a valid signature. The lineage has the certificates that the maker used before, oldest
/// first. The signature error says why the signature is not valid.
/// </summary>
public sealed record AppPackage(
    string Package,
    string Label,
    string VersionName,
    long VersionCode,
    int MinSdk,
    int TargetSdk,
    IReadOnlyList<string> Abis,
    IReadOnlyList<string> Permissions,
    string? MainActivity,
    byte[]? Icon,
    IReadOnlyList<string> Signers,
    IReadOnlyList<string> Lineage,
    string? SignatureError);

/// <summary>
/// Whether apps can start. The reason for a setup is missing, incomplete, outdated or missing_abi, and the message says it for
/// people. The download size is in bytes, and null when Google's list could not be read. <c>Setup</c> is what a setup does now, or
/// how the last one failed.
/// </summary>
public sealed record PlatformStatus(
    bool Installed,
    int Api,
    IReadOnlyList<string> Abis,
    string? Reason,
    string? Message,
    long? DownloadSize,
    SetupEvent? Setup,
    BrowserStatus? Browser = null);

/// <summary>
/// Which browser shows the web pages of apps. Own says that a setup got it. The reason is missing, outdated or unsupported, and a
/// setup cannot help with the last one. The message is the same for people. Terms is the address of Google's terms for the browser
/// of a setup.
/// </summary>
public sealed record BrowserStatus(
    bool Installed,
    bool Own,
    string? Version,
    string? Path,
    string? Reason,
    string? Message,
    long DownloadSize,
    string Terms);

/// <summary>Google's license for the platform files.</summary>
public sealed record License(string Id, string Text);

/// <summary>
/// What a setup does now. The kind is waiting, download, interrupted, verify, unpack, prepare, finished or failed. Done and total are
/// bytes, or for unpack the parts of a package. Seconds is the time until the next try, for interrupted. The warning says why apps
/// start slower than they could.
/// </summary>
public sealed record SetupEvent(
    [property: JsonPropertyName("event")] string Kind,
    long Done,
    long Total,
    long Seconds,
    string? Name,
    string? Warning,
    SetupError? Error);

/// <summary>Why a setup failed.</summary>
public sealed record SetupError(string Kind, string Message);

/// <summary>A request that failed.</summary>
public sealed class BareApkException(string kind, string message) : Exception(message)
{
    /// <summary>The kind, for programs: not_found, timeout, ended and others.</summary>
    public string Kind { get; } = kind;
}
