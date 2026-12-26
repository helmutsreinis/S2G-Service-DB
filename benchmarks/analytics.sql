select sum(qty) as units,avg(price) as mean,min(price) as low,max(price) as high from bench.items
select sum(price*qty) as total,avg(qty) as mean,min(qty) as low,max(qty) as high from bench.items where active=true
select category,sum(price*qty) as total,avg(price) as mean,min(qty) as low,max(qty) as high,count(*) as n from bench.items group by category order by category
