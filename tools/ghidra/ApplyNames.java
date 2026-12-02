// Applies a name dump to a program, so it can serve as a BSim source.
//
// BSim matches functions between two programs and carries names across, which
// means one side has to have names to begin with. Ours live in an IDA database
// for Bedrock 1.1.5, dumped to a text file of "rva name" lines. This reads
// that file and renames the matching functions here.
//
// Names are applied as USER_DEFINED so they outrank anything the analyser
// invented, and functions are created where the dump says there is one but
// Ghidra disagreed — an unnamed gap is a function BSim can never match.
//
// @category Violence
// @runtime Java

import java.io.BufferedReader;
import java.io.FileReader;
import java.util.ArrayList;
import java.util.List;

import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.Function;
import ghidra.program.model.symbol.SourceType;

public class ApplyNames extends GhidraScript {

    /** Names IDA generates itself carry no information worth transferring. */
    private static final String[] AUTOMATIC = {
        "sub_", "loc_", "unknown_", "nullsub_", "j_", "byte_", "word_", "dword_",
        "qword_", "off_", "flt_", "dbl_", "stru_", "asc_", "unk_"
    };

    @Override
    public void run() throws Exception {
        String[] arguments = getScriptArgs();
        if (arguments.length < 1) {
            println("ApplyNames: expected the path of a name dump");
            return;
        }

        List<String[]> entries = read(arguments[0]);
        println("ApplyNames: " + entries.size() + " candidate names");

        long imageBase = currentProgram.getImageBase().getOffset();
        int renamed = 0;
        int created = 0;
        int missed = 0;
        int refused = 0;

        for (String[] entry : entries) {
            if (monitor.isCancelled()) {
                break;
            }

            long rva;
            try {
                rva = Long.parseLong(entry[0], 16);
            } catch (NumberFormatException malformed) {
                continue;
            }

            Address address = toAddr(imageBase + rva);
            Function function = getFunctionAt(address);

            if (function == null) {
                // The dump says a function starts here and Ghidra missed it.
                // Creating it is worth trying: a function that does not exist
                // cannot be matched against anything later.
                try {
                    function = createFunction(address, null);
                }
                catch (Exception refusedHere) {
                    function = null;
                }

                if (function == null) {
                    missed++;
                    continue;
                }
                created++;
            }

            // Ghidra already knows the exported and mangled names, and objects
            // to being told one it has. That is one entry's problem and must
            // not be the whole pass's: eighty thousand names should not be lost
            // to a handful of collisions.
            try {
                function.setName(entry[1], SourceType.USER_DEFINED);
                renamed++;
            }
            catch (Exception rejected) {
                refused++;
            }
        }

        println("ApplyNames: renamed " + renamed + ", of which " + created
                + " needed creating; " + refused + " refused, " + missed
                + " could not be placed");
    }

    /** Reads "rva name" lines, dropping comments and IDA's own inventions. */
    private List<String[]> read(String path) throws Exception {
        List<String[]> entries = new ArrayList<>();

        try (BufferedReader reader = new BufferedReader(new FileReader(path))) {
            String line;
            while ((line = reader.readLine()) != null) {
                line = line.trim();
                if (line.isEmpty() || line.startsWith("#")) {
                    continue;
                }

                int space = line.indexOf(' ');
                if (space <= 0) {
                    continue;
                }

                String name = line.substring(space + 1).trim();
                // The dump prefixes hand-given names with "r_"; drop it so the
                // names read the way they were written in the first place.
                if (name.startsWith("r_")) {
                    name = name.substring(2);
                }

                if (isAutomatic(name)) {
                    continue;
                }

                entries.add(new String[] { line.substring(0, space), name });
            }
        }

        return entries;
    }

    private boolean isAutomatic(String name) {
        for (String prefix : AUTOMATIC) {
            if (name.startsWith(prefix)) {
                return true;
            }
        }
        return false;
    }
}
