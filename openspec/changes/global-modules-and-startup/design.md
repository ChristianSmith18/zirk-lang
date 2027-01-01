## Global modules

A global module counts once any module imports it. A provider of the module or of
its imports comes before a global one for the same contract, so a module can
replace it. Only the module says that it is global: a class does not decide who
sees it.

## What starts

The compiler already creates the application providers in order, in one
function. That function tells an `HTTPModuleStart` before and after each one.
The last object announced without a time is where a start is stuck. Requests do
not run any of this code. The language has no optional functions, so without an
observer the calls reach one that does nothing.

## Members of abstract classes

A class can adopt several abstract classes, extend another class and declare its
members in any order, so the position of a member in the abstract class says
nothing about the object. Each class keeps a table for every abstract class among
its ancestors, with its methods and the offset of each field, beside the ones of
its contracts. A precompiled package brings its own tables, so they are verified
before they are used.
