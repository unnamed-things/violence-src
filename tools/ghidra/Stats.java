// Reports what names a program actually carries.
//
// Applying a name dump reports how many entries it placed, which is not the
// same as whether the names worth having arrived. This counts what is there
// and prints a sample, so a naming pass can be judged on its result rather
// than on its own summary.
//
// Optional arguments are names to look for specifically.
//
// @category Violence
// @runtime Java

import java.util.ArrayList;
import java.util.List;

import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.Function;
import ghidra.program.model.symbol.SourceType;

public class Stats extends GhidraScript {

    @Override
    public void run() throws Exception {
        int total = 0;
        int scoped = 0;
        int userDefined = 0;
        List<String> sample = new ArrayList<>();

        for (Function function : currentProgram.getFunctionManager().getFunctions(true)) {
            total++;

            String name = function.getName();
            if (name.contains("::")) {
                scoped++;
                if (sample.size() < 10) {
                    sample.add(name + " @ " + function.getEntryPoint());
                }
            }
            if (function.getSymbol().getSource() == SourceType.USER_DEFINED) {
                userDefined++;
            }
        }

        println("Stats: " + total + " functions, " + userDefined + " named by hand, "
                + scoped + " with a C++ scope");

        for (String entry : sample) {
            println("Stats:   " + entry);
        }

        // Specific names the caller cares about, so a missing one is obvious.
        for (String wanted : getScriptArgs()) {
            List<Function> found = getGlobalFunctions(wanted);
            if (found.isEmpty()) {
                println("Stats: MISSING " + wanted);
            }
            else {
                println("Stats: found   " + wanted + " @ " + found.get(0).getEntryPoint());
            }
        }
    }
}
