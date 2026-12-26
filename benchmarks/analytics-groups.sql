select region,sum(qty) as units,count(*) as n from bench.regions group by region order by region
select bucket,sum(qty) as units,count(*) as n from bench.regions group by bucket order by bucket
select region,bucket,sum(qty) as units,count(*) as n from bench.regions group by region,bucket order by region,bucket limit 32
