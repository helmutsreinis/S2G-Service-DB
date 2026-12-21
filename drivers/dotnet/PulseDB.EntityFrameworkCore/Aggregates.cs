using Microsoft.EntityFrameworkCore;
using Microsoft.EntityFrameworkCore.Diagnostics;
using Microsoft.EntityFrameworkCore.Query;
using Microsoft.EntityFrameworkCore.Query.SqlExpressions;
using System.Reflection;

namespace PulseDB.EntityFrameworkCore;

public static class PulseAggregates
{
    private static Exception ServerOnly() => new NotSupportedException("Use inside a grouped PulseDB query");
    public static double? PopulationVariance<T>(this DbFunctions _, IEnumerable<T> values) where T : struct => throw ServerOnly();
    public static double? PopulationStandardDeviation<T>(this DbFunctions _, IEnumerable<T> values) where T : struct => throw ServerOnly();
    public static bool? BoolAnd(this DbFunctions _, IEnumerable<bool> values) => throw ServerOnly();
    public static bool? BoolOr(this DbFunctions _, IEnumerable<bool> values) => throw ServerOnly();
}

internal sealed class AggregateProvider : RelationalAggregateMethodCallTranslatorProvider
{
    public AggregateProvider(RelationalAggregateMethodCallTranslatorProviderDependencies dependencies) : base(dependencies)
        => AddTranslators([new PulseAggregateTranslator(dependencies.SqlExpressionFactory)]);
}

internal sealed class PulseAggregateTranslator(ISqlExpressionFactory sql) : IAggregateMethodCallTranslator
{
    public SqlExpression? Translate(MethodInfo method, EnumerableExpression source, IReadOnlyList<SqlExpression> arguments,
        IDiagnosticsLogger<DbLoggerCategory.Query> logger)
    {
        if (method.DeclaringType != typeof(PulseAggregates)) return null;
        if (source.Selector is not ColumnExpression column || source.Predicate != null || source.IsDistinct)
            throw new NotSupportedException("Use a simple group column");
        string function = method.Name switch
        {
            nameof(PulseAggregates.PopulationVariance) => "VAR_POP",
            nameof(PulseAggregates.PopulationStandardDeviation) => "STDDEV_POP",
            nameof(PulseAggregates.BoolAnd) => "BOOL_AND",
            nameof(PulseAggregates.BoolOr) => "BOOL_OR",
            _ => throw new NotSupportedException()
        };
        return sql.Function(function, [column], true, [false], Nullable.GetUnderlyingType(method.ReturnType)!);
    }
}
