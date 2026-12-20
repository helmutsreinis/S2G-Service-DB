using PulseDB.WebhookExample;

if (args.Length != 1) throw new ArgumentException("Supply a private inbox directory");
var receiver = new Receiver(args[0],
    Environment.GetEnvironmentVariable("PULSE_HOOK_KEY") ?? throw new ArgumentException("Set PULSE_HOOK_KEY"),
    Environment.GetEnvironmentVariable("PULSE_PREVIOUS_HOOK_KEY"));
await using var app = receiver.Build();
await app.StartAsync();
Console.WriteLine(app.Urls.Single() + "/events");
await app.WaitForShutdownAsync();
