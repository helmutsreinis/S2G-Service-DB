using Microsoft.EntityFrameworkCore.Query;
using Microsoft.EntityFrameworkCore.Query.SqlExpressions;
using Microsoft.EntityFrameworkCore.Storage;
using System.Linq.Expressions;
using System.Text;

namespace PulseDB.EntityFrameworkCore;

internal sealed class Identifiers(RelationalSqlGenerationHelperDependencies dependencies) : RelationalSqlGenerationHelper(dependencies)
{
    internal static string Name(string name)
    {
        if (string.IsNullOrEmpty(name) || char.IsAsciiDigit(name[0]) || name.Any(c => !char.IsAsciiLetterOrDigit(c) && c != '_'))
            throw new NotSupportedException("Expected a simple PulseDB identifier");
        return name.ToLowerInvariant();
    }
    internal static string Table(string name, string? schema) =>
        Name(schema ?? throw new NotSupportedException("Specify the PulseDB database via ToTable(table, database)")) + "." + Name(name);

    public override string DelimitIdentifier(string identifier) => Name(identifier);
    public override void DelimitIdentifier(StringBuilder builder, string identifier) => builder.Append(Name(identifier));
}

internal sealed class ProcessorFactory(RelationalParameterBasedSqlProcessorDependencies dependencies)
    : IRelationalParameterBasedSqlProcessorFactory
{
    public RelationalParameterBasedSqlProcessor Create(RelationalParameterBasedSqlProcessorParameters parameters)
        => new Processor(dependencies, parameters);

    private sealed class Processor(RelationalParameterBasedSqlProcessorDependencies dependencies,
        RelationalParameterBasedSqlProcessorParameters parameters) : RelationalParameterBasedSqlProcessor(dependencies, parameters)
    {
        public override Expression Process(Expression queryExpression, ParametersCacheDecorator parameters)
        {
            var result = base.Process(queryExpression, parameters);
            if (result is SelectExpression { Limit: { } limit })
            {
                var value = limit switch
                {
                    SqlParameterExpression parameter => parameters.GetAndDisableCaching()[parameter.Name],
                    SqlConstantExpression constant => constant.Value,
                    _ => null
                };
                if (value is not (int and >= 1 and <= 10000))
                    throw new NotSupportedException("PulseDB Take must be between 1 and 10000");
            }
            return result;
        }
    }
}

internal sealed class GeneratorFactory(QuerySqlGeneratorDependencies dependencies) : IQuerySqlGeneratorFactory
{
    public QuerySqlGenerator Create() => new Generator(dependencies);
}

internal sealed class Generator(QuerySqlGeneratorDependencies dependencies) : QuerySqlGenerator(dependencies)
{
    protected override void GenerateRootCommand(Expression expression)
    {
        if (expression is not SelectExpression)
            throw new NotSupportedException("Use SaveChanges for writes");
        base.GenerateRootCommand(expression);
    }

    protected override Expression VisitSelect(SelectExpression select)
    {
        if (select.Tables is not [TableExpression table] || select.IsDistinct || select.Offset != null ||
            select.GroupBy.Count != 0 || select.Having != null || select.Tags.Count != 0)
            throw new NotSupportedException("Expected a single, untagged table without grouping, Distinct or Skip");
        bool count = select.Projection is [{ Expression: SqlFunctionExpression { Name: "COUNT", Arguments: [SqlFragmentExpression { Sql: "*" }] } }];
        if (!count && (select.Limit == null || select.Projection.Count == 0))
            throw new NotSupportedException("Use Take(1..10000), First or Single for bounded PulseDB queries");

        Sql.Append("SELECT ");
        for (int i = 0; i < select.Projection.Count; i++)
        {
            if (i > 0) Sql.Append(", ");
            if (count) Sql.Append("COUNT(*)");
            else if (select.Projection[i].Expression is ColumnExpression column) Visit(column);
            else throw new NotSupportedException("Only column and Count projections are supported");
            // PulseDB serializes row objects in key order. EF reads by ordinal.
            Sql.Append($" AS p{i:D5}");
        }
        Sql.Append(" FROM ").Append(Identifiers.Table(table.Name, table.Schema));
        if (select.Predicate != null)
        {
            Sql.Append(" WHERE ");
            Visit(select.Predicate);
        }
        for (int i = 0; i < select.Orderings.Count; i++)
        {
            var order = select.Orderings[i];
            int ordinal = select.Projection.ToList().FindIndex(p => p.Expression.Equals(order.Expression));
            if (ordinal < 0) throw new NotSupportedException("Project the ordering column");
            Sql.Append(i == 0 ? " ORDER BY " : ", ").Append($"p{ordinal:D5}").Append(order.IsAscending ? " ASC" : " DESC");
        }
        if (select.Limit != null)
        {
            Sql.Append(" LIMIT ");
            Visit(select.Limit);
        }
        return select;
    }

    protected override Expression VisitColumn(ColumnExpression column)
    {
        Sql.Append(Identifiers.Name(column.Name));
        return column;
    }

    protected override Expression VisitSqlConstant(SqlConstantExpression constant)
    {
        if (constant.Value is bool flag) Sql.Append(flag ? "true" : "false");
        else return base.VisitSqlConstant(constant);
        return constant;
    }
}
