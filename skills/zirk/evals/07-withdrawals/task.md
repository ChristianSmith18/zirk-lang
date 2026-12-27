# Withdrawals

An account starts with 100. Withdraw 30, then 100, then 50. A withdrawal above
the balance raises your own exception and changes nothing. Print the balance
after each successful withdrawal, and `rejected:` with the amount otherwise.

Write the program in `main.zrk`.

Expected standard output:

```text
70
rejected: 100
20
```
