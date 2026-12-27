using Microsoft.EntityFrameworkCore;
using System.Linq.Expressions;

namespace PulseDB.EntityFrameworkCore;

/// <summary>Compiles a parameterized EF collection query for a single model.</summary>
public static class PulseCompiledQuery
{
    /// <summary>
    /// Build EF's query executor and materializer without enumerating any rows.
    /// Keep the returned delegate per model, and supply a live context on each call.
    /// The sample parameter is only used to construct the initial enumerable.
    /// </summary>
    public static Func<TContext, TParameter, IAsyncEnumerable<TResult>> Prepare<TContext, TParameter, TResult>(
        TContext context, TParameter sample,
        Expression<Func<TContext, TParameter, IQueryable<TResult>>> query)
        where TContext : DbContext
    {
        ArgumentNullException.ThrowIfNull(context);
        ArgumentNullException.ThrowIfNull(query);
        var execute = EF.CompileAsyncQuery(query);
        // CompileAsyncQuery alone delays compilation until the first invocation.
        // Invoking a collection query creates its enumerable. No MoveNext, no
        // connection open, and no context or results stored by this helper.
        _ = execute(context, sample);
        return execute;
    }
}
