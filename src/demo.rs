use crate::{Result, Session};
use serde_json::{Value, json};
pub const SEED: &str = r#"
CREATE DATABASE Retail;
CREATE DATABASE Automation;
USE Retail;
CREATE TABLE Customers (Id BIGINT PRIMARY KEY, Name VARCHAR(250) NOT NULL, Email TEXT UNIQUE, Metadata JSON);
CREATE TABLE Products (Id BIGINT PRIMARY KEY, Name TEXT, PurchasePrice DECIMAL(18,2), SellPrice DECIMAL(18,2));
CREATE TABLE Orders (Id BIGINT PRIMARY KEY, CustomerId BIGINT NOT NULL, Status TEXT, Total DECIMAL(18,2), OriginalRequest JSON, Attachment BLOB, FOREIGN KEY (CustomerId) REFERENCES Customers(Id) ON DELETE CASCADE);
CREATE TABLE OrderItems (Id BIGINT PRIMARY KEY, OrderId BIGINT, ProductId BIGINT, FOREIGN KEY (OrderId) REFERENCES Orders(Id) ON DELETE CASCADE, FOREIGN KEY (ProductId) REFERENCES Products(Id) ON DELETE RESTRICT);
CREATE TABLE Payments (Id BIGINT PRIMARY KEY, OrderId BIGINT, FOREIGN KEY (OrderId) REFERENCES Orders(Id) ON DELETE CASCADE);
CREATE TABLE CustomerAddresses (Id BIGINT PRIMARY KEY, CustomerId BIGINT, FOREIGN KEY (CustomerId) REFERENCES Customers(Id) ON DELETE CASCADE);
CREATE TABLE Inventory (Id BIGINT PRIMARY KEY, ProductId BIGINT, Quantity INT, ReorderThreshold INT);
CREATE TABLE AuditEvents (Id BIGINT PRIMARY KEY, Details JSON);
CREATE TABLE Suppliers (Id BIGINT PRIMARY KEY, Name TEXT);
CREATE TABLE Tenants (Id BIGINT PRIMARY KEY, Name TEXT);
CREATE TABLE Subscriptions (Id BIGINT PRIMARY KEY, Metadata JSON);
CREATE TABLE Categories (Id BIGINT PRIMARY KEY, Name TEXT);
CREATE COLLECTION Documents;
CREATE TABLE Automation.Workflows (Id BIGINT PRIMARY KEY, Name TEXT);
CREATE TABLE Automation.Executions (Id BIGINT PRIMARY KEY, Status TEXT, Error TEXT);
CREATE TABLE Automation.ExecutionSteps (Id BIGINT PRIMARY KEY, ExecutionId BIGINT);
INSERT INTO Customers (Id,Name,Email,Metadata) VALUES (1,'Jānis','j@example.invalid',@profile);
INSERT INTO Customers (Id,Name) VALUES (2,'Māra');
INSERT INTO Products (Id,Name,PurchasePrice) VALUES (42,'Atlas',75.99);
INSERT INTO Inventory (Id,ProductId,Quantity,ReorderThreshold) VALUES (1,42,1,3);
INSERT INTO Orders (Id,CustomerId,Status,Total,OriginalRequest,Attachment) VALUES (11,1,'Completed',29.99,@profile,'AP8=');
INSERT INTO Orders (Id,CustomerId,Status,Total) VALUES (12,1,'Completed',10);
INSERT INTO Orders (Id,CustomerId,Status,Total) VALUES (13,2,'Pending',99);
INSERT INTO OrderItems (Id,OrderId,ProductId) VALUES (101,11,42);
INSERT INTO OrderItems (Id,OrderId,ProductId) VALUES (102,11,42);
INSERT INTO OrderItems (Id,OrderId,ProductId) VALUES (103,12,42);
INSERT INTO OrderItems (Id,OrderId,ProductId) VALUES (104,13,42);
INSERT INTO Payments (Id,OrderId) VALUES (301,11);
INSERT INTO Payments (Id,OrderId) VALUES (302,12);
INSERT INTO CustomerAddresses (Id,CustomerId) VALUES (401,1);
INSERT INTO Documents (Id,Content) VALUES (1,@profile);
INSERT INTO Automation.Executions (Id,Status,Error) VALUES (500,'Failed','Step timed out');
"#;
pub fn seed(s: &mut Session) -> Result<()> {
    s.sql("begin", Value::Null)?;
    for line in SEED.trim().lines() {
        s.sql(
            line,
            json!({"profile":{"address":{"country":"LV"},"tags":["Rīga","demo"]}}),
        )?;
    }
    s.sql("commit", Value::Null)?;
    Ok(())
}
pub const HOOK: &str = "CREATE WEBHOOK AffordableSamsung ON Retail.Products AFTER INSERT WHEN CONTAINS(NEW.Name, 'Samsung', 'ignore_case') AND NEW.PurchasePrice < 200 DESTINATION fixture";
