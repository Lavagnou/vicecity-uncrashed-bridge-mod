// SPDX-License-Identifier: GPL-3.0-or-later
// For each function entry (args[0], hex per line): its callers (with call site), decompiled
// when no bigger than args[2]. Output args[1].
import ghidra.app.script.GhidraScript;
import ghidra.app.decompiler.*;
import ghidra.program.model.address.*;
import ghidra.program.model.listing.*;
import ghidra.program.model.symbol.*;
import java.nio.file.*;
import java.util.*;

public class Callers extends GhidraScript {
    @Override
    protected void run() throws Exception {
        String[] a = getScriptArgs();
        long maxSize = Long.parseLong(a[2]);
        StringBuilder out = new StringBuilder();
        Set<Function> dec = new LinkedHashSet<>();
        for (String l : Files.readAllLines(Paths.get(a[0]))) {
            l = l.trim(); if (l.isEmpty()) continue;
            Address ad = toAddr(Long.parseUnsignedLong(l.replace("0x", ""), 16));
            out.append("\n##### CALLEE ").append(l).append("\n");
            for (Reference r : getReferencesTo(ad)) {
                Function f = getFunctionContaining(r.getFromAddress());
                out.append("  from ").append(r.getFromAddress()).append(" ").append(r.getReferenceType())
                   .append(" in ").append(f == null ? "?" : f.getEntryPoint() + " size " + f.getBody().getNumAddresses()).append("\n");
                if (f != null && f.getBody().getNumAddresses() <= maxSize) dec.add(f);
            }
        }
        DecompInterface d = new DecompInterface();
        d.openProgram(currentProgram);
        for (Function f : dec) {
            out.append("\n=== ").append(f.getEntryPoint()).append(" size ").append(f.getBody().getNumAddresses()).append("\n");
            DecompileResults r = d.decompileFunction(f, 60, monitor);
            out.append(r != null && r.decompileCompleted() ? r.getDecompiledFunction().getC() : "decompile failed\n");
        }
        Files.writeString(Paths.get(a[1]), out.toString());
        println("callers done: " + dec.size());
    }
}
