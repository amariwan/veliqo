# Debugging workflow

Use for a bug, failing test, crash, hang or performance regression.

## 1. Reproduce

- Get the exact command, input, platform and error.
- Reproduce deterministically before theorizing. If it is flaky, record the rate.

## 2. Reduce

- Shrink the input and the code path until the failure is minimal.
- Confirm the reduced case still fails for the same reason.

## 3. Explain

- Read the relevant code and the full error, not the last line.
- Form a hypothesis that predicts an observable difference.
- Instrument in the smallest way: a temporary assertion, log or debugger.
  Remove the instrumentation afterward.

## 4. Check the cause

- Confirm the hypothesis by changing one thing and observing the predicted
  effect. A fix that makes the symptom disappear without explanation is not a
  diagnosis.
- For safety paths, check whether the bug could have mutated data before
  failing. Preserve state.

## 5. Fix

- Fix the cause, not the symptom. Keep the fix minimal and inside the scope.
- Add the regression test first when practical; it must fail without the fix.

## 6. Verify and report

- Run the focused test, then the crate gate.
- Report: reproduction, cause, fix, tests, remaining risk. If unresolved,
  report what was ruled out and the next discriminating experiment.

## Stop conditions

Escalate if the bug is a data-loss or security incident, if it requires real
user data, or if the cause is outside this repository.
