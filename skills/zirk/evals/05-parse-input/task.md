# Parse input

Read lines until the input ends. For each line that is an integer, add it to a
total; for each that is not, print `not a number:` and the line. Report the
failure to the caller with a `Result`. Finally print the total.

Write the program in `main.zrk`. It reads standard input.

Expected standard output for this input:

```text
40
seven
2
```

```text
not a number: seven
total: 42
```
