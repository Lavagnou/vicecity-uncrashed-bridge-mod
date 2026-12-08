// SPDX-License-Identifier: GPL-3.0-or-later
// Decompiles the functions containing the given addresses (one hex VA per line in args[0]),
// writing to args[1]: the access instruction (the one before each address), the function,
// its callers, and its C.
import ghidra.app.script.GhidraScript;
import ghidra.app.decompiler.*;
import ghidra.program.model.address.*;
import ghidra.program.model.listing.*;
import ghidra.program.model.symbol.*;
import java.io.*;
import java.nio.file.*;
import java.util.*;

public class DecompileAt extends GhidraScript {
    @Override
    protected void run() throws Exception {
        String[] args = getScriptArgs();
        List<String> lines = Files.readAllLines(Paths.get(args[0]));
        int maxLines = args.length > 2 ? Integer.parseInt(args[2]) : 200;
        DecompInterface d = new DecompInterface();
        d.openProgram(currentProgram);
        Listing listing = currentProgram.getListing();
        Map<Address, List<String>> byFunc = new LinkedHashMap<>();
        StringBuilder out = new StringBuilder();
        for (String l : lines) {
            l = l.trim();
            if (l.isEmpty()) continue;
            Address a = toAddr(Long.parseUnsignedLong(l.replace("0x", ""), 16));
            Instruction before = listing.getInstructionBefore(a);
            Function f = getFunctionContaining(before != null ? before.getAddress() : a);
            String acc = before == null ? "?" : before.getAddress() + "  " + before;
            if (f == null) { out.append("NOFUNC ").append(l).append(" ").append(acc).append("\n"); continue; }
            byFunc.computeIfAbsent(f.getEntryPoint(), k -> new ArrayList<>()).add(l + "  <-  " + acc);
        }
        for (Map.Entry<Address, List<String>> e : byFunc.entrySet()) {
            Function f = getFunctionAt(e.getKey());
            out.append("\n=== FUNCTION ").append(f.getName()).append(" @ ").append(f.getEntryPoint())
               .append(" size ").append(f.getBody().getNumAddresses()).append("\n");
            for (String s : e.getValue()) out.append("  access ").append(s).append("\n");
            Set<Function> callers = f.getCallingFunctions(monitor);
            out.append("  callers (").append(callers.size()).append("):");
            int k = 0;
            for (Function c : callers) { if (k++ >= 12) break; out.append(" ").append(c.getEntryPoint()); }
            out.append("\n");
            DecompileResults r = d.decompileFunction(f, 60, monitor);
            if (r != null && r.decompileCompleted()) {
                String[] c = r.getDecompiledFunction().getC().split("\n");
                for (int i = 0; i < Math.min(c.length, maxLines); i++) out.append("    ").append(c[i]).append("\n");
                if (c.length > maxLines) out.append("    ... (").append(c.length - maxLines).append(" more lines)\n");
            } else {
                out.append("    decompile failed\n");
            }
        }
        Files.writeString(Paths.get(args[1]), out.toString());
        println("wrote " + byFunc.size() + " functions");
    }
}
