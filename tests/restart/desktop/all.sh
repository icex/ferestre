#!/bin/bash
# all.sh MACHINE: every program through restarts, one after the other, and all at once with the power cut
G=games/LOCAL-ALL; A="$G/judge.log $G/d12.log $G/vk.log $G/snd.log $G/gdi.log"
[ "$SHORT" = 1 ] || for t in Judge Eleven Twelve Vulkan; do I=LOCAL-${t^^}; l=game.log; [ $t = Judge ] && l=judge.log; ./play.sh $1 $t $I 1 games/$I/$l; done
GROW=0 LINES0=5 ./play.sh $1 Paint LOCAL-PAINT 1 games/LOCAL-PAINT/game.log
./play.sh $1 All LOCAL-ALL 2 $A
HOW=cut ./cycle.sh $1 All LOCAL-ALL 1 $A
