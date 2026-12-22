using System.Text.Json;
using PulseDB.Client;
using PulseDB.Data;
using S2GPulseWeb.Web.Data;
using S2GPulseWeb.Web.Logic;
using S2GPulseWeb.Web.Logic.Nodes;
using S2GPulseWeb.Web.Logic.Nodes.DatabaseQueryBuilder;
using S2GPulseWeb.Web.Logic.Nodes.Postgres;
using static Workload;

// Test host only. Both drivers consume the same signed output of DatabaseQueryBuilderNode.
// These two connections are created by the harness. No connection is selected via workflow data.
internal sealed class FixtureQueryNode(NodeExecutionManager manager, PulsePool pool, string? postgres)
    : BaseNodeExecutor(manager)
{
    public override string NodeType => postgres == null ? "PulseDB" : "Postgresql";
    public override List<string> GetOutputParameters() => PostgresOutputs.OutputParameters();
    readonly PostgresQueryService service = new();

    protected override Task<NodeExecutionResult> InternalExecuteAsync(WorkflowNode node,
        Dictionary<string, object?> inputData, string userId) => InternalExecuteAsync(node, inputData, userId, default);

    protected override async Task<NodeExecutionResult> InternalExecuteAsync(WorkflowNode node,
        Dictionary<string, object?> inputData, string userId, CancellationToken token)
    {
        var config = new PostgresConfig
        {
            QueryBuilderPayloadJson = (string)inputData["PayloadJson"]!,
            RequireQueryBuilderPayload = true,
            ConnectionString = postgres
        };
        QueryBuilderPayloadApplier.ApplyToPostgres(config);
        if (postgres != null)
        {
            var result = await service.ExecuteAsync(config, token);
            return result.Ok ? PostgresOutputs.Success(result) : PostgresOutputs.Failure(result);
        }

        // Keep the PostgreSQL builder's SQL intact. Values remain bound parameters.
        await using var db = new PulseConnection(pool);
        await db.OpenAsync(token);
        await using var cmd = db.CreateCommand();
        cmd.CommandText = config.Query!;
        cmd.CommandTimeout = config.TimeoutSeconds;
        foreach (var p in config.Parameters!)
            cmd.Parameters.Add(new PulseParameter(p.Name, PostgresParameterBinder.Coerce(p.Type, p.Value)));
        var output = PostgresResult.Success();
        await using var reader = await cmd.ExecuteReaderAsync(token);
        for (int i = 0; i < reader.FieldCount; i++) output.Columns.Add(reader.GetName(i));
        while (await reader.ReadAsync(token))
        {
            if (output.Rows.Count == config.MaxRows) { output.Truncated = true; break; }
            var row = new Dictionary<string, object?>();
            for (int i = 0; i < reader.FieldCount; i++)
                row.Add(reader.GetName(i), reader.IsDBNull(i) ? null : reader.GetValue(i));
            output.Rows.Add(row);
        }
        output.RowsAffected = Math.Max(0, reader.RecordsAffected);
        return PostgresOutputs.Success(output);
    }
}

internal sealed class NodePath
{
    readonly DatabaseQueryBuilderNode builder;
    readonly FixtureQueryNode target;
    public NodePath(PulsePool pool, string? postgres)
    {
        var manager = new NodeExecutionManager();
        builder = new(manager);
        target = new(manager, pool, postgres);
    }

    static QueryBuilderFilterRule Equal(string name, string value) =>
        new() { Field = name, Value = new() { Value = value } };

    async Task<Dictionary<string, object?>> Execute(DatabaseQueryBuilderConfig config)
    {
        config.DatabaseType = DatabaseQueryBuilderDbTypes.Postgresql;
        config.Schema = "flow";
        var node = new WorkflowNode { Id = Guid.NewGuid(), NodeType = builder.NodeType, Configuration = JsonSerializer.Serialize(config) };
        var built = await builder.ExecuteAsync(node, new(), "fixture");
        Require(built.Success && node.Status == NodeStatus.Success, built.ErrorMessage ?? "build");
        var query = new WorkflowNode { Id = Guid.NewGuid(), NodeType = target.NodeType };
        var result = await target.ExecuteAsync(query, built.OutputData, "fixture");
        Require(result.Success && query.Status == NodeStatus.Success, result.ErrorMessage ?? "execute");
        return result.OutputData;
    }

    public async Task Run(Workload suite)
    {
        await suite.Measure("node", 160, async i =>
        {
            var result = await Execute(new()
            {
                Table = "workflows", SelectFields = ["name", "ownerid"],
                Filter = new() { Rules = [Equal("ownerid", $"user{i % 20}")] },
                Sort = [new() { Field = "name", Direction = "desc" }], Limit = 10, Offset = 5
            });
            var rows = JsonSerializer.Deserialize<JsonElement>((string)result["RowsJson"]!);
            Require((int)result["Count"]! == 10 && rows.GetArrayLength() == 10 &&
                (string)result["name"]! == $"Flow {880 + i % 20:0000}" &&
                rows[9].GetProperty("name").GetString() == $"Flow {700 + i % 20:0000}", "builder page");
        });
        await suite.Probe("nodeJoin", async () =>
        {
            var result = await Execute(new()
            {
                Table = "workflows", Alias = "w", SelectColumns = [
                    new() { Field = "w.name", As = "name" }, new() { Field = "r.executioncount", As = "executioncount" }],
                Joins = [new() { Type = "left", Schema = "flow", Table = "runs", Alias = "r",
                    On = [new() { LeftField = "w.id", RightField = "r.workflowid" }] }],
                Filter = new() { Rules = [Equal("w.name", "Flow 0850")] }, Limit = 5
            });
            Require((int)result["Count"]! == 1 && Convert.ToInt32(result["executioncount"]) == 850, "left join");
        });
        await suite.Probe("nodeCount", async () =>
        {
            var result = await Execute(new()
            {
                Table = "runs", Operation = "count", Filter = new() { Rules = [
                    new() { Field = "executioncount", Operator = "between", Value = new() { Value = "850", Type = "Int" },
                        Value2 = new() { Value = "859", Type = "Int" } }] }
            });
            var rows = JsonSerializer.Deserialize<JsonElement>((string)result["RowsJson"]!);
            Require(rows[0].EnumerateObject().Single().Value.GetInt32() == 10, "count between");
        });
        await suite.Probe("nodeLike", async () =>
        {
            var result = await Execute(new()
            {
                Table = "workflows", SelectFields = ["name"], Limit = 100,
                Filter = new() { Rules = [new() { Field = "name", Operator = "startswith", Value = new() { Value = "Flow 085" } }] }
            });
            Require((int)result["Count"]! == 10, "starts with");
        });
        await suite.Probe("nodeCrud", async () =>
        {
            QueryBuilderAssignment Field(string key, string value, string type = "String") =>
                new() { Field = key, Value = new() { Value = value, Type = type } };
            var filter = new QueryBuilderFilterGroup { Rules = [Equal("id", "sample")] };
            var add = await Execute(new() { Table = "items", Operation = "insert",
                Assignments = [Field("id", "sample"), Field("label", "Rīga's order_50%"), Field("qty", "3", "Int")] });
            Require((int)add["RowsAffected"]! == 1, "insert");
            var update = await Execute(new() { Table = "items", Operation = "update", Filter = filter,
                Assignments = [Field("qty", "9", "Int")] });
            Require((int)update["RowsAffected"]! == 1, "update");
            var read = await Execute(new() { Table = "items", Filter = filter, SelectFields = ["label", "qty"], Limit = 1 });
            Require((string)read["label"]! == "Rīga's order_50%" && Convert.ToInt32(read["qty"]) == 9, "readback");
            var escaped = await Execute(new() { Table = "items", SelectFields = ["id"],
                Filter = new() { Rules = [new() { Field = "label", Operator = "contains", Value = new() { Value = "_50%" } }] } });
            Require((int)escaped["Count"]! == 1, "escaped wildcard");
            var remove = await Execute(new() { Table = "items", Operation = "delete", Filter = filter });
            Require((int)remove["RowsAffected"]! == 1, "delete");
            Require((int)(await Execute(new() { Table = "items", Filter = filter, Limit = 1 }))["Count"]! == 0, "deleted");
        });
    }
}
