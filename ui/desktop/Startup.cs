using System.Diagnostics;
using System.Text.Json;

namespace PulseDB.Studio;

// Updated on the window dispatcher. Only timings and recovery counters cross
// the WebView boundary. Never send paths, server output or row contents.
internal sealed class Startup(int checkpointMiB)
{
    readonly Stopwatch clock = Stopwatch.StartNew();
    readonly Dictionary<string, long> timings = [];
    string stage = "opening";
    long since;
    ulong bytes, total, frames;
    bool? checkpoint;
    string? failure;

    public bool Ready => stage == "ready";
    public bool Failed => stage == "failed";

    public void Move(string next)
    {
        if (stage == next || Ready || Failed) return;
        if (next is "ready" or "failed") clock.Stop();
        var now = clock.ElapsedMilliseconds;
        timings[stage] = now - since;
        since = now;
        stage = next;
    }

    public void Fail(string message)
    {
        failure = message;
        Move("failed");
    }

    public void Read(JsonElement progress)
    {
        switch (progress.GetProperty("stage").GetString())
        {
            case "checkpoint": Move("checkpoint"); break;
            case "replay":
                Move("replay");
                bytes = progress.GetProperty("bytes").GetUInt64();
                total = progress.GetProperty("total").GetUInt64();
                frames = progress.GetProperty("frames").GetUInt64();
                checkpoint = progress.GetProperty("checkpoint").GetBoolean();
                break;
            case "finalize": Move("finalize"); break;
            case "services": Move("services"); break;
            case "failed":
                Fail(progress.GetProperty("locked").GetBoolean()
                    ? "This store is already open. Disconnect here and use the running server’s HTTP address."
                    : "Could not load the store. Disconnect and check the folder, permissions and store integrity.");
                break;
            default: throw new InvalidDataException("Unknown startup stage.");
        }
    }

    public byte[] Snapshot() => JsonSerializer.SerializeToUtf8Bytes(new {
        stage, elapsedMs = clock.ElapsedMilliseconds, timings, bytes, total, frames,
        checkpoint, checkpointMiB, failure
    });
}
