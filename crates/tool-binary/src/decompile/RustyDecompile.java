// Decompiles the function at a file offset and writes the C to a file, for
// rusty-tool-binary. Arguments: <file offset> <output file>.
//@category Rusty

import ghidra.app.decompiler.DecompInterface;
import ghidra.app.decompiler.DecompileResults;
import ghidra.app.script.GhidraScript;
import ghidra.program.model.address.Address;
import ghidra.program.model.listing.Function;

import java.io.PrintWriter;
import java.util.List;

public class RustyDecompile extends GhidraScript {
    @Override
    public void run() throws Exception {
        String[] args = getScriptArgs();
        long offset = Long.parseLong(args[0]);
        try (PrintWriter out = new PrintWriter(args[1], "UTF-8")) {
            List<Address> found = currentProgram.getMemory().locateAddressesForFileOffset(offset);
            if (found.isEmpty()) {
                out.println("ERROR no address for file offset " + offset);
                return;
            }
            Address at = found.get(0);
            Function function = getFunctionContaining(at);
            if (function == null) {
                function = createFunction(at, null);
            }
            if (function == null) {
                out.println("ERROR no function at " + at);
                return;
            }
            DecompInterface decompiler = new DecompInterface();
            try {
                decompiler.openProgram(currentProgram);
                DecompileResults result = decompiler.decompileFunction(function, 120, monitor);
                if (!result.decompileCompleted() || result.getDecompiledFunction() == null) {
                    out.println("ERROR " + result.getErrorMessage());
                    return;
                }
                out.println("FUNCTION " + function.getName() + " " + function.getEntryPoint());
                out.print(result.getDecompiledFunction().getC());
            } finally {
                decompiler.dispose();
            }
        }
    }
}
