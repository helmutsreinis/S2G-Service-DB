namespace S2GPulseWeb.Web.Logic.Nodes;

// The shared editor DTOs live in SqlNode.cs alongside the SQL Server client.
// Supply only the fields needed by S2G's payload applier and parameter binder.
public sealed class SqlParameter
{
    public string Name { get; set; } = "";
    public string Type { get; set; } = "String";
    public string? Value { get; set; }
}

public sealed class SqlNodeConfig
{
    public string? QueryBuilderPayloadJson { get; set; }
    public bool RequireQueryBuilderPayload { get; set; }
    public string? Query { get; set; }
    public List<SqlParameter>? Parameters { get; set; }
}
