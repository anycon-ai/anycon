create table if not exists daily_sales (
  day        date    not null,
  sku        text    not null,
  units      integer not null,
  revenue    bigint  not null,
  primary key (day, sku)
);

insert into daily_sales (day, sku, units, revenue)
select o.created_at::date, l.sku, sum(l.quantity), sum(l.quantity * l.unit_price)
from orders o
join order_lines l on l.order_id = o.id
where o.created_at::date = current_date - 1
group by 1, 2
on conflict (day, sku) do update set units = excluded.units, revenue = excluded.revenue;
