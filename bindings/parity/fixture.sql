CREATE TABLE customer(id integer primary key,name text);
CREATE TABLE invoice(id integer primary key,customer_id integer,amount integer);
INSERT INTO customer VALUES (1,'Ada'),(2,'Léo'),(3,'Bea');
INSERT INTO invoice VALUES (10,1,120),(11,1,140),(12,2,NULL),(13,NULL,33);
