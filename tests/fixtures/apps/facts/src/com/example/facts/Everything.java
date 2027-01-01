package com.example.facts;

/** Reads also everything else, in which the name of the program or of the computer could be left. */
public final class Everything extends Facts {
    @Override
    void askMore(Table table) {
        Texts.ask(table, this);
    }
}
