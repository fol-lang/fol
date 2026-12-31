# Breaking errors

`panic` keyword allows a program to terminate immediately and provide feedback to the caller of the program. It should be used when a program reaches an unrecoverable state. This most commonly occurs when a bug of some kind has been detected and it’s not clear to the programmer how to handle the error.

```
pro main(): int = {
    panic "Hello";
    .echo("End of main");                                                       //unreachable statement
}
```

In the above example, the program will terminate immediately when it encounters the `panic` keyword.
It prints the message to standard error and exits with status 101:
```
fol runtime fault: Hello
  at src/main.fol:2
```

Trying to acces an out of bound element of array:
```
pro main(): int = {
    var a: arr[int, 3] = {10,20,30};
    var b: int = a[10];                                                         //faults since index 10 cannot be reached
    return b;
}
```
Output:
```
fol runtime fault: index out of bounds: the len is 3 but the index is 10
  at src/main.fol:3
```
A program can invoke `panic` if business rules are violated, for example: if the value assigned to the variable is odd it throws an error:
```
pro main(): int = {
   var no = 13; 
   //try with odd and even
   if (no % 2 == 0) {
      .echo("Thank you , number is even");
   } else {
      panic "NOT_AN_EVEN"; 
   }
   .echo("End of main");
}
```

Output:
```
fol runtime fault: NOT_AN_EVEN
  at src/main.fol:7
```

## What a fault does

A `panic`, a failed `assert`, and a fault the runtime raises, such as an index out
of bounds or a division by zero, all end the program the same way: the message
goes to standard error and the exit status is 101. The line after the message
names the source line: the file as seen from the root of its package, after the
name of the package when it is not the program's own. It makes no difference which
task faulted; a spawned task takes the whole program down with it.

Running out of stack, usually from recursion that never ends, is a fault too:

```
fol runtime fault: stack overflow
  at src/main.fol:6
```

So is running out of memory:

```
fol runtime fault: allocation failed: the size is 4096
  at src/main.fol:4
```

Inside a routine exported to C it is different: a fault is contained and returned
to the caller as `FOL_STATUS_PANIC` (see [Interop](../950_interop/_index.md)). The
memory of the routines it leaves is released, but their finalizers do not run (see
[Finalization](../800_memory/160_finalization.md#panics-and-faults)). A
stack overflow in a C program is not caught, and the operating system stops the
program with a segmentation fault.
