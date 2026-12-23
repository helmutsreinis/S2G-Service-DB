using System.Reflection;
using System.Runtime.Loader;
using System.Runtime.Versioning;
using System.Text;
using System.Text.Json;
using Microsoft.EntityFrameworkCore.Infrastructure;
using Microsoft.EntityFrameworkCore.Migrations;
using Microsoft.EntityFrameworkCore.Migrations.Operations;
using PulseDB.EntityFrameworkCore;

// This process never receives the store path or a database password. Migration
// constructors and Up methods are project code, so restrict use to trusted projects.
Console.OutputEncoding = new UTF8Encoding(false);
var output = Console.Out;
Console.SetOut(TextWriter.Null);
try
{
    var file = Path.GetFullPath(args.Single());
    var resolver = new AssemblyDependencyResolver(file);
    AssemblyLoadContext.Default.Resolving += (context, name) =>
    {
        var path = resolver.ResolveAssemblyToPath(name);
        if (path == null && name.Name != null && Path.GetFileName(name.Name) == name.Name)
            path = Path.Combine(Path.GetDirectoryName(file)!, name.Name + ".dll");
        return path != null && File.Exists(path) ? context.LoadFromAssemblyPath(path) : null;
    };
    var assembly = AssemblyLoadContext.Default.LoadFromAssemblyPath(file);
    if (assembly.GetCustomAttribute<TargetFrameworkAttribute>()?.FrameworkName != ".NETCoreApp,Version=v10.0")
        throw new NotSupportedException("Choose a net10.0 migrations assembly.");
    var ef = assembly.GetReferencedAssemblies().FirstOrDefault(n => n.Name == "Microsoft.EntityFrameworkCore.Relational");
    if (ef?.Version?.Major != 10)
        throw new NotSupportedException("Choose the EF Core 10 project containing the migration classes.");
    var groups = assembly.DefinedTypes
        .Where(t => !t.IsAbstract && !t.ContainsGenericParameters && typeof(Migration).IsAssignableFrom(t))
        .Select(t => new { Type = t, Id = t.GetCustomAttribute<MigrationAttribute>()?.Id,
            Context = t.GetCustomAttribute<DbContextAttribute>()?.ContextType })
        .ToArray();
    if (groups.Length == 0) throw new InvalidOperationException("No EF migrations found in this assembly.");
    if (groups.Any(m => m.Context == null || string.IsNullOrWhiteSpace(m.Id)))
        throw new InvalidOperationException("A migration lacks a DbContext or Migration attribute. Check its designer file.");
    var contexts = new List<object>();
    foreach (var group in groups.GroupBy(m => m.Context!).OrderBy(g => g.Key.FullName, StringComparer.Ordinal))
    {
        var series = new MigrationSeries();
        var rows = new List<object>();
        if (group.Select(m => m.Id).Distinct(StringComparer.OrdinalIgnoreCase).Count() != group.Count())
            throw new InvalidOperationException("Duplicate migration ID for " + group.Key.FullName);
        string? blocked = null;
        foreach (var m in group.OrderBy(m => m.Id, StringComparer.Ordinal))
        {
            var id = m.Id!;
            var version = rows.Count + 1;
            if (blocked == null)
            {
                try
                {
                    var migration = (Migration)Activator.CreateInstance(m.Type)!;
                    migration.ActiveProvider = "PulseDB.EntityFrameworkCore";
                    var operations = migration.UpOperations;
                    foreach (var operation in operations)
                    {
                        CheckProvider(operation);
                        if (operation is CreateTableOperation create)
                            foreach (var column in create.Columns) CheckProvider(column);
                    }
                    var (name, statements) = series.Append(id, migration);
                    if (statements.Length == 0) throw new NotSupportedException("No PulseDB schema operations.");
                    rows.Add(new { id, version, name, statements });
                    continue;
                }
                catch (Exception ex)
                {
                    blocked = $"{id} · {ex.GetBaseException().Message}";
                }
            }
            rows.Add(new { id, version, error = blocked });
        }
        contexts.Add(new { context = group.Key.FullName, migrations = rows });
    }
    output.Write(JsonSerializer.Serialize(new { contexts }));
    return 0;
}
catch (Exception ex)
{
    var error = ex is ReflectionTypeLoadException types
        ? types.LoaderExceptions.FirstOrDefault()?.Message ?? types.Message
        : ex.GetBaseException().Message;
    output.Write(JsonSerializer.Serialize(new { error }));
    return 1;
}

static void CheckProvider(MigrationOperation op)
{
    // Foreign identity and storage annotations must never silently disappear.
    foreach (var a in op.GetAnnotations())
        if (a.Name.Contains(':') && !a.Name.StartsWith("PulseDB:", StringComparison.Ordinal)
            && !a.Name.StartsWith("Relational:", StringComparison.Ordinal))
            throw new NotSupportedException($"Provider-specific annotation {a.Name} needs a PulseDB migration.");
}
