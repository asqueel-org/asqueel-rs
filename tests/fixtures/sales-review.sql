CREATE TEMP TABLE customer (customer_key integer PRIMARY KEY, full_name text);
CREATE TEMP TABLE invoice (id integer PRIMARY KEY, customer_ref integer, net_amount numeric(12,2));
INSERT INTO pg_temp.customer VALUES (1, 'Ada'), (2, 'Bea');
INSERT INTO pg_temp.invoice VALUES
    (2, 1, 12.50), (3, 2, 99.99), (1, 1, 12.50), (4, 1, 18.75), (5, NULL, 10.05);
