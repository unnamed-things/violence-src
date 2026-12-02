// Carries function names from a BSim database onto the current program.
//
// BSim scores how alike two functions are from their decompiled form, which
// survives a recompile far better than any byte pattern. Given a database
// built from a version of the game that has names, this asks it about every
// unnamed function here and adopts the answer when the answer is clear.
//
// Two rules keep it from inventing things:
//
//   * A function that already has a name given by a person is never touched.
//   * A match is adopted only when the best candidate is clearly ahead of the
//     runner-up. Two plausible names scoring the same is not an answer, and
//     recording one of them anyway would poison everything built on top.
//
// Everything adopted is written to a report, with its score, so the result can
// be reviewed rather than taken on trust.
//
// Arguments: <bsim database URL> <report path> [similarity] [margin]
//
// @category Violence
// @runtime Java

import java.io.PrintWriter;
import java.net.URL;
import java.util.ArrayList;
import java.util.Iterator;
import java.util.List;

import ghidra.app.script.GhidraScript;
import ghidra.features.bsim.query.BSimClientFactory;
import ghidra.features.bsim.query.FunctionDatabase;
import ghidra.features.bsim.query.GenSignatures;
import ghidra.features.bsim.query.description.DescriptionManager;
import ghidra.features.bsim.query.description.FunctionDescription;
import ghidra.features.bsim.query.protocol.QueryNearest;
import ghidra.features.bsim.query.protocol.ResponseNearest;
import ghidra.features.bsim.query.protocol.SimilarityNote;
import ghidra.features.bsim.query.protocol.SimilarityResult;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.Function;
import ghidra.program.model.symbol.SourceType;

public class PortNames extends GhidraScript {

    /** Functions queried per round trip. Whole-program in one go exhausts the heap. */
    private static final int BATCH = 1000;

    /** Candidates asked for per function; enough to see the runner-up. */
    private static final int CANDIDATES = 5;

    /** Below this a match is not worth looking at. */
    private double similarityFloor = 0.75;

    /**
     * How far ahead of a differently-named runner-up the winner must be.
     *
     * Without this, two unrelated functions that both resemble ours equally
     * would hand over whichever the database happened to return first.
     */
    private double margin = 0.05;

    private int adopted;
    private int ambiguous;
    private int unmatched;

    @Override
    public void run() throws Exception {
        String[] arguments = getScriptArgs();
        if (arguments.length < 2) {
            println("PortNames: expected <database URL> <report path> [similarity] [margin]");
            return;
        }

        if (arguments.length > 2) {
            similarityFloor = Double.parseDouble(arguments[2]);
        }
        if (arguments.length > 3) {
            margin = Double.parseDouble(arguments[3]);
        }

        List<Function> pending = unnamedFunctions();
        println("PortNames: " + pending.size() + " functions to ask about, floor "
                + similarityFloor + ", margin " + margin);

        URL url = BSimClientFactory.deriveBSimURL(arguments[0]);

        try (FunctionDatabase database = BSimClientFactory.buildClient(url, false);
                PrintWriter report = new PrintWriter(arguments[1])) {

            if (!database.initialize()) {
                println("PortNames: cannot open the database: " + database.getLastError().message);
                return;
            }

            report.println("# rva\tsimilarity\tname");

            for (int start = 0; start < pending.size(); start += BATCH) {
                if (monitor.isCancelled()) {
                    break;
                }

                int end = Math.min(start + BATCH, pending.size());
                queryBatch(database, pending.subList(start, end), report);

                println("PortNames: " + end + "/" + pending.size() + " asked, " + adopted
                        + " adopted, " + ambiguous + " ambiguous");
                report.flush();
            }
        }

        println("PortNames: adopted " + adopted + ", ambiguous " + ambiguous
                + ", no match " + unmatched);
    }

    /** Functions Ghidra named itself, which are the ones worth asking about. */
    private List<Function> unnamedFunctions() {
        List<Function> pending = new ArrayList<>();

        for (Function function : currentProgram.getFunctionManager().getFunctions(true)) {
            if (function.isThunk() || function.isExternal()) {
                continue;
            }
            // Anything a person or an earlier run named already outranks a guess.
            if (function.getSymbol().getSource() == SourceType.DEFAULT
                    || function.getSymbol().getSource() == SourceType.ANALYSIS) {
                pending.add(function);
            }
        }

        return pending;
    }

    private void queryBatch(FunctionDatabase database, List<Function> batch, PrintWriter report)
            throws Exception {

        GenSignatures signatures = new GenSignatures(false);
        try {
            signatures.setVectorFactory(database.getLSHVectorFactory());
            signatures.openProgram(currentProgram, null, null, null, null, null);

            for (Function function : batch) {
                signatures.scanFunction(function);
            }

            DescriptionManager manager = signatures.getDescriptionManager();

            QueryNearest query = new QueryNearest();
            query.manage = manager;
            query.max = CANDIDATES;
            query.thresh = similarityFloor;
            query.signifthresh = 0.0;

            ResponseNearest response = query.execute(database);
            if (response == null) {
                println("PortNames: query failed: " + database.getLastError().message);
                return;
            }

            for (SimilarityResult result : response.result) {
                adopt(result, report);
            }
        }
        finally {
            signatures.dispose();
        }
    }

    /** Takes the winning name, if there is a clear winner. */
    private void adopt(SimilarityResult result, PrintWriter report) throws Exception {
        Iterator<SimilarityNote> notes = result.iterator();
        if (!notes.hasNext()) {
            unmatched++;
            return;
        }

        SimilarityNote best = notes.next();
        String name = best.getFunctionDescription().getFunctionName();

        if (isGenerated(name)) {
            unmatched++;
            return;
        }

        // A runner-up under a different name, scoring nearly as well, means the
        // database cannot tell these functions apart. Neither can we.
        while (notes.hasNext()) {
            SimilarityNote other = notes.next();
            FunctionDescription description = other.getFunctionDescription();

            if (!description.getFunctionName().equals(name)
                    && best.getSimilarity() - other.getSimilarity() < margin) {
                ambiguous++;
                return;
            }
        }

        Address address = toAddr(result.getBase().getAddress());
        Function function = getFunctionAt(address);
        if (function == null) {
            unmatched++;
            return;
        }

        function.setName(name, SourceType.IMPORTED);
        adopted++;

        long rva = address.getOffset() - currentProgram.getImageBase().getOffset();
        report.printf("%x\t%.4f\t%s%n", rva, best.getSimilarity(), name);
    }

    /** Whether a name is one a tool invented rather than one somebody chose. */
    private boolean isGenerated(String name) {
        return name == null
                || name.startsWith("FUN_")
                || name.startsWith("SUB_")
                || name.startsWith("sub_")
                || name.startsWith("thunk_")
                || name.isBlank();
    }
}
