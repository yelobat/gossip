;;; gossip-transfers.el --- Files between devices, for gossip -*- lexical-binding: t -*-
;;
;; Author: Luke Holland
;; Package-Requires: ((emacs "28.1"))
;; SPDX-License-Identifier: MIT
;;
;;; Commentary:
;;
;; `M-x gossip-transfers' shows what is on its way between your devices and
;; those of others, what came, and what waits.  It is the other side of
;; `gossip-everyone': the same blobs, one for each device, which fill up as
;; something arrives.  Choose some, and \\`s' sends them a file, or a folder
;; packed into one.
;;
;;; Code:

(require 'gossip-blobs)
(declare-function dired-jump "dired-x")

(defconst gossip-transfers--most 50 "How many are listed.")
(defconst gossip-transfers--moments 45 "How many moments of one are kept.")

(defvar-local gossip-transfers--list nil "Files as gossipd tells of them, the newest first.
What is ours to keep: `:moments', when it had how much, the last first.")
(defvar-local gossip-transfers--asked nil "Non-nil while we ask for them; `again' if we have to once more.")
(defvar-local gossip-transfers--loaded nil "Non-nil once we know them, or why not, as a string.")
(defvar-local gossip-transfers--pick nil "The key of the one the keys are on, or nil for the newest.")
(defvar-local gossip-transfers--look nil "The one that is looked at closely, as (KEY . INSIDE).")
(defvar-local gossip-transfers--later nil "The keys of offers that can wait.")
(defvar-local gossip-transfers--answered 0 "When an offer was answered: the same key does not answer the next.")
(defvar-local gossip-transfers--form nil "What is about to be sent.")

(defvar gossip-transfers-mode-map
  (let ((map (make-sparse-keymap)))
    (dolist (key '("<down>" "n" "C-n")) (define-key map (kbd key) #'gossip-transfers-next))
    (dolist (key '("<up>" "C-p")) (define-key map (kbd key) #'gossip-transfers-previous))
    (define-key map (kbd "RET") #'gossip-transfers-look)
    (define-key map (kbd "SPC") #'gossip-transfers-change)
    (define-key map (kbd "TAB") #'gossip-transfers-next-line)
    (define-key map (kbd "s") #'gossip-transfers-send)
    (define-key map (kbd "p") #'gossip-transfers-pause)
    (define-key map (kbd "x") #'gossip-transfers-stop)
    (define-key map (kbd "o") #'gossip-transfers-show)
    (define-key map (kbd "y") #'gossip-transfers-save)
    (define-key map (kbd "u") #'gossip-transfers-unpack)
    (define-key map (kbd "U") #'gossip-transfers-always-unpack)
    (define-key map (kbd "d") #'gossip-transfers-decline)
    (define-key map (kbd "m") #'gossip-everyone)
    (define-key map (kbd "f") #'undefined)
    (define-key map (kbd "q") #'gossip-transfers-quit)
    map)
  "Keymap for `gossip-transfers-mode'.")

(defvar gossip-transfers--row-map
  (let ((map (make-sparse-keymap)))
    (define-key map [mouse-1] #'gossip-transfers-mouse)
    map)
  "Keymap on a file.")

(define-derived-mode gossip-transfers-mode gossip-everyone-mode "Gossip-Files"
  "Files between devices: how far they are, what came, and sending more.
\\{gossip-transfers-mode-map}"
  (setq gossip-blobs--lines 12))

;;;###autoload
(defun gossip-transfers ()
  "Show the files that were sent and received, and how far each is."
  (interactive)
  (gossip-ensure)
  (pop-to-buffer-same-window (get-buffer-create gossip-blobs--name))
  (unless (eq major-mode 'gossip-transfers-mode)
    (gossip-transfers-mode))
  ;; This asks for the files, too.
  (gossip-ui--fetch)
  (gossip-blobs--draw))

;; What gossipd says

(defun gossip-transfers--ask ()
  "Ask what became of the files.  Only once at a time."
  (cond (gossip-transfers--asked (setq gossip-transfers--asked 'again))
        ((gossip--live-p)
         (setq gossip-transfers--asked t)
         (let ((buffer (current-buffer)))
           (cl-flet ((here (then)
                       (lambda (reply)
                         (when (buffer-live-p buffer)
                           (with-current-buffer buffer
                             (when (gossip-blobs--files-p) (funcall then reply)))))))
             (gossip-ui--ask 'file/recent (list :limit gossip-transfers--most)
                             (here #'gossip-transfers--set)
                             (here (lambda (err)
                                     (setq gossip-transfers--asked nil
                                           gossip-transfers--loaded
                                           (if (string-prefix-p "unknown method" (plist-get err :message)) "This needs a newer gossipd: restart it."
                                             (gossip-ui--line (plist-get err :message))))
                                     (gossip-blobs--go)))))))))

(defun gossip-transfers--set (all)
  "ALL are the newest files, the last of them the newest."
  (let ((again (eq gossip-transfers--asked 'again)) (now (float-time)) (old gossip-transfers--list))
    (setq gossip-transfers--asked nil gossip-transfers--loaded t gossip-transfers--list (nreverse (append all nil)))
    (dolist (f gossip-transfers--list)
      ;; At its end, so that it can be changed in place.
      (nconc f (list :moments (plist-get (gossip-transfers--find (plist-get f :key) old) :moments)))
      (when (gossip-transfers--moving-p f)
        (gossip-transfers--at f now (or (plist-get f :so-far) 0))))
    ;; The cursor stays on the same one, whatever comes.
    (unless (gossip-transfers--find gossip-transfers--pick)
      (setq gossip-transfers--pick (plist-get (car gossip-transfers--list) :key)))
    (unless (gossip-transfers--find (car gossip-transfers--look)) (setq gossip-transfers--look nil))
    (when-let* (((not gossip-transfers--look))
                (offer (seq-find (lambda (f) (and (equal (plist-get f :state) "asked")
                                                  (not (member (plist-get f :key) gossip-transfers--later))))
                                 gossip-transfers--list)))
      (gossip-transfers--look-at offer))
    (when again (gossip-transfers--ask))
    (gossip-blobs--go)))

(defun gossip-transfers--find (key &optional all)
  "The file with KEY among ALL, or among those that are listed."
  (and key (seq-find (lambda (f) (equal (plist-get f :key) key)) (or all gossip-transfers--list))))

(defun gossip-transfers--at (f now so-far)
  "SO-FAR bytes of F are there NOW."
  (plist-put f :so-far so-far)
  (let ((moments (plist-get f :moments)))
    (when (or (null moments) (> (- now (caar moments)) 0.24))
      (plist-put f :moments (seq-take (cons (cons now so-far) moments) gossip-transfers--moments)))))

(defun gossip-transfers--hear (method params)
  "METHOD says with PARAMS how far one is.  Whether that is all there is to know."
  (when-let* ((state (plist-get params :state))
              ((not (member state '("done" "failed" "stopped" "declined" "missing"))))
              (f (pcase method
                   ('transfer/update (seq-find (lambda (f) (equal (plist-get f :transfer-id) (plist-get params :id))) gossip-transfers--list))
                   ('transfer/arriving (gossip-transfers--find (plist-get params :key))))))
    (gossip-transfers--at f (float-time) (or (plist-get params :sent) (plist-get params :so-far) 0))
    (plist-put f :size (or (plist-get params :size) (plist-get f :size)))
    (plist-put f :state state)
    t))

(defun gossip-transfers--note (method params)
  "Show on the page what METHOD with PARAMS tells.  Others may want it, too."
  (with-demoted-errors "gossip: %S"
    (gossip-blobs--on-page
      (when (gossip-blobs--files-p)
        (let ((name (symbol-name method)) (form gossip-transfers--form))
          (cond ((eq method 'file/packing)
                 (when (and (plist-get form :packing) (equal (plist-get form :path) (plist-get params :path)))
                   (plist-put form :packing (or (plist-get params :read) 0))
                   (gossip-blobs--go)))
                ((eq method 'transfer/progress))
                ((or (string-prefix-p "file/" name) (string-prefix-p "transfer/" name)
                     (and (string-prefix-p "msg/" name) (equal (plist-get params :kind) "file")))
                 (if (gossip-transfers--hear method params) (gossip-blobs--go)
                   (gossip-transfers--ask))))))))
  (memq method '(file/packing transfer/arriving)))

(defun gossip-transfers--refresh ()
  "It is time to ask what changed."
  (gossip-blobs--on-page (when (gossip-blobs--files-p) (gossip-transfers--ask))))

(add-hook 'gossip-notification-functions #'gossip-transfers--note)
(add-hook 'gossip-ui-refresh-functions #'gossip-transfers--refresh)

;; What one of them is

(defun gossip-transfers--mine-p (f) "Whether F goes out from here." (gossip-ui--true (plist-get f :mine)))
(defun gossip-transfers--is (f &rest states) "Whether F is in one of STATES." (member (plist-get f :state) states))
(defun gossip-transfers--moving-p (f) "Whether F is on its way right now." (gossip-transfers--is f "sending" "arriving"))

(defun gossip-transfers--ours-to-stop-p (f)
  "Whether F can still be held back here."
  (and (gossip-transfers--mine-p f) (not (gossip-transfers--is f "done" "failed" "stopped" "declined" "missing"))))

(defun gossip-transfers--with (f)
  "The account at the other end of F."
  (gossip-ui--account (if (gossip-transfers--mine-p f) (gossip-ui--to f) (gossip-ui--from f))))

(defun gossip-transfers--device (f)
  "What the other end of F is called."
  (let ((id (gossip-transfers--with f))) (gossip-ui--called id id)))

(defun gossip-transfers--what (f)
  "The name of F, and what kind of thing it is, as a cons."
  (let* ((body (gossip-ui--line (plist-get f :body))) (mine (gossip-transfers--mine-p f))
         (end (if mine (gossip-ui--to f) (gossip-ui--from f))) (here (if mine (gossip-ui--from f) (gossip-ui--to f)))
         (agent (cond ((string-search "/" end) end) ((string-search "/" here) here)))
         ;; Folders say in their name how many files they have.
         (folder (string-match "\\`\\(.*?\\)/? (\\([0-9]+ files?\\))\\'" body))
         (name (if folder (match-string 1 body) body))
         (kind (cond (folder (concat "folder, " (match-string 2 body))) ((gossip-ui--true (plist-get f :package)) "package") (t "file"))))
    (cons name
          ;; Whose agent it is, the list says already.
          (if agent (format "%s, %s %s" kind (if (equal agent (gossip-ui--from f)) "by" "for")
                            (car (last (split-string (gossip-ui--called agent agent) "/"))))
            kind))))

(defun gossip-transfers--share (f)
  "How much of F is there, from 0 to 1, while that is neither all nor nothing."
  (let ((so-far (or (plist-get f :so-far) 0)) (size (or (plist-get f :size) 0)))
    (and (> size 0) (or (gossip-transfers--moving-p f) (and (gossip-transfers--is f "waiting" "paused") (> so-far 0)))
         (min 1.0 (/ (float so-far) size)))))

(defun gossip-transfers--percent (share) "SHARE in words." (format "%d%%" (floor (* 100 share))))

(defun gossip-transfers--speed (f)
  "Bytes in a second of F, over the last few, or nil."
  (let* ((moments (plist-get f :moments)) (now (float-time)) (last (car moments))
         (first (seq-find (lambda (m) (< (- now (car m)) 4)) (reverse moments))))
    (when-let* ((first) (time (- (car last) (car first))) ((> time 0.4)) (bytes (- (cdr last) (cdr first))) ((> bytes 0)))
      (max 1 (floor (/ bytes time))))))

(defun gossip-transfers--left (s)
  "S seconds in words."
  (cond ((< s 60) (format "%d s" (max 1 s)))
        ((< s 3600) (format "%d min %d s" (/ s 60) (% s 60)))
        (t (format "%d h %d min" (/ s 3600) (% (/ s 60) 60)))))

(defun gossip-transfers--starts (f)
  "When F will begin to move, or nil if it is only waiting its turn."
  (let ((person (gossip-ui--person (gossip-transfers--with f))))
    (cond ((and (gossip-ui--true (plist-get person :outdated)) (seq-some (lambda (id) (string-search "/" id)) (list (gossip-ui--from f) (gossip-ui--to f))))
           (format "starts when %s has updated gossip" (gossip-transfers--device f)))
          ((not (gossip-ui--true (plist-get person :online))) (format "starts when %s is online" (gossip-transfers--device f))))))

(defun gossip-transfers--said (f)
  "What became of F, in words."
  (let* ((there (gossip-ui--true (plist-get (gossip-ui--person (gossip-transfers--with f)) :online)))
         (path (car (append (plist-get f :paths) nil))) (error (gossip-ui--line (plist-get f :error)))
         (place (if path (abbreviate-file-name (directory-file-name (or (file-name-directory path) path))) "")))
    (pcase (plist-get f :state)
      ((or "sending" "arriving")
       (if-let* ((speed (gossip-transfers--speed f)))
           (format "%s/s, %s" (gossip-ui--size speed) (gossip-transfers--left (/ (max 0 (- (or (plist-get f :size) 0) (plist-get f :so-far))) speed)))
         ""))
      ((and "waiting" (guard (and (not there) (> (or (plist-get f :so-far) 0) 0)))) (format "goes on when %s is online" (gossip-transfers--device f)))
      ((and "waiting" (guard (and there (not (gossip-transfers--mine-p f))))) (format "waiting for %s" (gossip-transfers--device f)))
      ("waiting" (or (gossip-transfers--starts f) "next"))
      ("asked" "waits for your answer")
      ("coming" "on its way to you")
      ("here" (format (cond ((gossip-ui--true (plist-get f :gone)) "no longer in %s") ((> (length (plist-get f :left-out)) 0) (format "✓ unpacked, %d left out, in %%s" (length (plist-get f :left-out))))
                            ((gossip-ui--true (plist-get f :unpacked)) "✓ unpacked in %s") (t "✓ saved in %s")) place))
      ("missing" "not saved")
      ("done" (if (equal (plist-get f :there) "unpacked") "✓ there and unpacked" "✓ there"))
      ("failed" (if (member error '("stopped" "declined")) error (concat "not sent: " error)))
      (state (gossip-ui--line state)))))

(defun gossip-transfers--picked ()
  "The file the keys are on."
  (or (gossip-transfers--find gossip-transfers--pick) (car gossip-transfers--list)))

(defun gossip-transfers--seen ()
  "The file that is looked at closely, if any."
  (gossip-transfers--find (car gossip-transfers--look)))

(defun gossip-transfers--offer ()
  "The file whose offer is shown."
  (when-let* (((not gossip-transfers--form)) (f (gossip-transfers--seen)) ((gossip-transfers--is f "asked"))) f))

;; As blobs

(defun gossip-transfers--last ()
  "Alist of accounts to when something last went to or from them."
  (mapcar (lambda (f) (cons (gossip-transfers--with f) (if (gossip-transfers--moving-p f) 1.0e+20 (gossip-ui--ts f)))) gossip-transfers--list))

(defun gossip-transfers--fill (id)
  "How full the blob with ID is, or nil."
  (when-let* ((f (seq-find (lambda (f) (and (gossip-transfers--moving-p f)
                                            (equal id (if (gossip-transfers--mine-p f) (gossip-transfers--with f) gossip--node-id))))
                           gossip-transfers--list)))
    (gossip-transfers--share f)))

(defun gossip-transfers--moves-p ()
  "Whether pieces travel."
  (and gossip-animate (seq-some #'gossip-transfers--moving-p gossip-transfers--list)))

(defun gossip-transfers--under-way (now)
  "Where the pieces of what is on its way are at NOW, as lists (FROM X Y).
What waits is at the edge of whoever has it."
  (let (seen out)
    (dolist (f gossip-transfers--list)
      (let* ((waits (gossip-transfers--is f "waiting" "paused" "asked")) (mine (gossip-transfers--mine-p f)) (with (gossip-transfers--with f))
             (a (gossip-tank--find gossip-blobs--tank (if mine gossip--node-id with))) (b (gossip-tank--find gossip-blobs--tank (if mine with gossip--node-id)))
             (what (list with mine waits)))
        (when (and a b (or waits (gossip-transfers--moving-p f)) (not (member what seen)))
          (push what seen)
          (let* ((x (gossip-blob--x a)) (y (gossip-blob--y a)) (size (gossip-blob--size a)) (far (max 1.0 (gossip-tank--long (- (gossip-blob--x b) x) (- (gossip-blob--y b) y))))
                 (dx (/ (- (gossip-blob--x b) x) far)) (dy (/ (- (gossip-blob--y b) y) far)) (gap (max 1.0 (- far size (gossip-blob--size b))))
                 (time (if gossip-animate (* 0.5 (mod now 1000)) 0.0)))
            (dolist (d (if waits (list (+ size 1.6)) (cl-loop for i below 5 collect (+ size (* gap (mod (+ time (/ i 5.0)) 1.0))))))
              ;; Each way has its side, as on a road.
              (push (list (gossip-blob--id a) (- (+ x (* dx d)) dy) (+ y (* dy d) dx)) out))))))
    out))

(defun gossip-transfers--svg-pieces (now)
  "The pieces of what is on its way at NOW."
  (mapconcat (pcase-lambda (`(,from ,x ,y))
               (gossip-blobs--svg-box (- x 0.6) (- y 0.6) 1.2 1.2 0.2 (format "fill='%s'" (nth 1 (gossip-blobs--colours from)))))
             (gossip-transfers--under-way now) ""))

;; In words

(defun gossip-transfers--cell (s width &optional face)
  "S cut or filled to WIDTH columns, the last one free, in FACE."
  (if (<= width 0) ""
    (let ((s (truncate-string-to-width s (1- width) nil nil "…")))
      (concat (if face (propertize s 'face face) s) (make-string (- width (string-width s)) ?\s)))))

(defun gossip-transfers--tint (id)
  "The face for whoever has ID."
  (if (equal id gossip--node-id) 'gossip-title-face (list :foreground (gossip-ui--tint id) :weight 'bold)))

(defun gossip-transfers--arrow (f)
  "Which way F goes, and the face for that."
  (if (gossip-transfers--mine-p f) '("→" . gossip-accent-face) '("←" . gossip-online-face)))

(defun gossip-transfers--rows (rows)
  "Insert the list, no more than ROWS of it."
  (pcase-let* ((width (gossip-ui--width))
               (`(,device ,what ,kind ,size ,bar) (cond ((>= width 104) '(13 20 26 9 12)) ((>= width 72) '(13 21 0 9 12)) ((>= width 44) '(9 16 0 0 6)) (t '(0 12 0 0 0))))
               (picked (gossip-transfers--picked)) (at (or (seq-position gossip-transfers--list picked #'eq) 0)))
    (if (null gossip-transfers--list)
        (insert "  " (gossip-ui--dim (cond ((stringp gossip-transfers--loaded) gossip-transfers--loaded) (gossip-transfers--loaded "Nothing was sent or received yet.")
                                           (t "Loading…")))
                "\n")
      (insert "    " (gossip-ui--dim (concat (gossip-transfers--cell "Device" device) (gossip-transfers--cell "What" what) (gossip-transfers--cell "Kind" kind)
                                             (gossip-transfers--cell "Size" size) "How far"))
              "\n")
      (dolist (f (seq-take (nthcdr (max 0 (- (1+ at) (1- rows))) gossip-transfers--list) (1- rows)))
        (pcase-let* ((start (point)) (key (plist-get f :key)) (`(,arrow . ,face) (gossip-transfers--arrow f)) (`(,name . ,sort) (gossip-transfers--what f))
                     (share (gossip-transfers--share f)) (said (gossip-transfers--said f)))
          (insert (if (eq f picked) (propertize "▸ " 'face 'gossip-accent-face) "  ") (propertize arrow 'face face) " "
                  (gossip-transfers--cell (gossip-transfers--device f) device (gossip-transfers--tint (gossip-transfers--with f)))
                  (gossip-transfers--cell name what) (gossip-transfers--cell sort kind 'gossip-dim-face)
                  (gossip-transfers--cell (if (> (or (plist-get f :size) 0) 0) (gossip-ui--size (plist-get f :size)) "") size)
                  (if share (concat (if (> bar 0) (concat (gossip-ui--bar share bar (if (gossip-transfers--moving-p f) face 'gossip-dim-face)) " ") "")
                                    (propertize (format "%4s" (gossip-transfers--percent share)) 'face 'gossip-title-face) "  ")
                    "")
                  (propertize said 'face (cond ((string-prefix-p "✓" said) 'gossip-online-face) ((gossip-transfers--is f "asked") 'gossip-accent-face) (t 'gossip-dim-face)))
                  "\n")
          (when (eq f picked) (add-face-text-property start (point) 'hl-line t))
          (add-text-properties start (point) (list 'gossip-id (concat "file " key) 'gossip-file key 'mouse-face 'highlight
                                                   'keymap gossip-transfers--row-map)))))))

(defun gossip-transfers--count (n what) "N of WHAT, in words." (format "%d %s%s" n what (if (= n 1) "" "s")))
(defun gossip-transfers--amount (v) "How much V has inside, in words."
       (format "%s, %s" (gossip-transfers--count (or (plist-get v :files) 0) "file") (gossip-ui--size (plist-get v :size))))

(defun gossip-transfers--names (inside rows rest)
  "Lines about what is INSIDE, no more than ROWS; REST says more about all."
  (let* ((first (append (plist-get inside :first) nil))
         (all (or (plist-get inside :files) 0))
         (n (if (or (> (length first) rows) (> all (length first))) (min (length first) (max 0 (1- rows))) (length first))))
    (append (mapcar (lambda (item)
                      (let ((size (gossip-ui--size (plist-get item :size))) (to (plist-get item :to)))
                        (concat (gossip-transfers--cell (gossip-ui--line (plist-get item :name)) 28)
                                (gossip-ui--dim (cond (to (concat "→ " (gossip-ui--line to))) ((gossip-ui--true (plist-get item :program)) (concat size ", program")) (t size))))))
                    (seq-take first n))
            (when (> all n) (list (gossip-ui--dim (format "and %d more%s" (- all n) rest)))))))

(defun gossip-transfers--broken (inside)
  "Why nobody knows what is INSIDE, in words, or nil."
  (when-let* ((why (plist-get inside :error))) (concat "Cannot look inside: " (gossip-ui--line why))))

(defun gossip-transfers--insert-lines (lines &optional indent)
  "Insert LINES, each behind INDENT."
  (dolist (line lines) (insert "  " (or indent "") line "\n")))

(defun gossip-transfers--write-offer (f inside rows)
  "Insert what is known about F, which waits for an answer, and what is INSIDE it.
There are ROWS lines."
  (pcase-let ((`(,name . ,kind) (gossip-transfers--what f)))
    (insert "  " (propertize name 'face 'gossip-title-face)
            (gossip-ui--dim (format "  %s, %s, %s" kind (gossip-ui--size (plist-get f :size)) (gossip-ui--when (gossip-ui--ts f)))) "\n\n"))
  (if (or (not inside) (plist-get inside :error))
      (insert "  " (gossip-ui--dim (or (gossip-transfers--broken inside)
                                       (if (gossip-ui--true (plist-get f :package)) "Looking inside…" "Nothing is saved before you answer.")))
              "\n")
    (let ((programs (or (plist-get inside :programs) 0)) (links (or (plist-get inside :links) 0)) (top (plist-get inside :top)))
      (insert "  " (gossip-ui--dim "Inside  ") (gossip-transfers--count (or (plist-get inside :files) 0) "file")
              (pcase programs (0 "") (1 ", 1 of them a program") (n (format ", %d of them programs" n)))
              (if (> links 0) (concat ", " (gossip-transfers--count links "link")) "") "\n")
      (gossip-transfers--insert-lines
       (gossip-transfers--names inside (- rows 3) (if top (format ", all of them inside %s/" (gossip-ui--line top)) "")) "        "))))

(defun gossip-transfers--curve (f)
  "How fast F was, the latest at the right; empty while it cannot be told."
  (let* ((moments (reverse (plist-get f :moments)))
         (speeds (cl-loop for (a b) on moments while b collect (/ (max 0.0 (- (cdr b) (cdr a))) (max 0.01 (- (car b) (car a))))))
         (most (apply #'max 1.0 speeds)))
    (if (and (gossip-transfers--moving-p f) (gossip-transfers--speed f))
        (concat (make-string (max 0 (- gossip-transfers--moments 1 (length speeds))) ?▁)
                (mapconcat (lambda (s) (string (aref "▁▂▃▄▅▆▇" (round (* 6 (/ s most)))))) speeds ""))
      "")))

(defun gossip-transfers--sender (f)
  "Who sent F, and when."
  (let ((from (gossip-ui--from f)))
    (format "%s, %s" (cond ((equal from gossip--node-id) "you") ((gossip-transfers--mine-p f) (gossip-ui--called from from)) (t (gossip-transfers--device f)))
            (gossip-ui--when (gossip-ui--ts f)))))

(defun gossip-transfers--write-closely (f inside rows)
  "Insert everything about F, and what is INSIDE it, in ROWS lines."
  (let* ((width (gossip-ui--width)) (person (gossip-ui--person (gossip-transfers--with f)))
         (share (or (gossip-transfers--share f) (if (gossip-transfers--is f "done" "here") 1.0 0.0))) (path (car (append (plist-get f :paths) nil)))
         (facts (list (list "Speed" (gossip-transfers--curve f) 'gossip-accent-face)
                      (list "Now" (gossip-transfers--said f)) (list "What" (cdr (gossip-transfers--what f)))
                      (list "Way" (cond ((not (or (gossip-transfers--share f) (gossip-transfers--is f "waiting"))) "")
                                        ((not (gossip-ui--true (plist-get person :online))) "none right now")
                                        ((equal (plist-get person :path) "relay") "through a relay") (t "direct")))
                      (list "Sent by" (gossip-transfers--sender f))
                      (list (if (gossip-transfers--mine-p f) "From" "Saved as") (if path (abbreviate-file-name path) ""))
                      (list "Left out" (mapconcat #'gossip-ui--line (plist-get f :left-out) "; ") 'gossip-warn-face)
                      (list "Inside" (or (gossip-transfers--broken inside) "") 'gossip-dim-face)))
         (right (mapcar (pcase-lambda (`(,name ,say ,face)) (concat (gossip-ui--dim (gossip-transfers--cell name 10)) (if face (propertize say 'face face) say)))
                        (seq-remove (lambda (fact) (string-empty-p (nth 1 fact))) facts)))
         (left (and inside (not (plist-get inside :error)) (>= width 90) (gossip-transfers--names inside (- rows 2) ""))) (wide 46))
    (insert "  " (gossip-ui--bar share (max 8 (- width 24))
                                 (cond ((= share 1.0) 'gossip-online-face) ((gossip-transfers--moving-p f) (cdr (gossip-transfers--arrow f))) (t 'gossip-dim-face)))
            (format " %4s" (gossip-transfers--percent share)) (if (> (or (plist-get f :size) 0) 0) (gossip-ui--dim (format "  of %s" (gossip-ui--size (plist-get f :size)))) "") "\n\n")
    (gossip-transfers--insert-lines
     (if (not left) right
       (cl-loop for i below (max (length left) (length right))
                collect (concat (gossip-transfers--cell (or (nth i left) "") wide) (gossip-ui--dim "│ ") (or (nth i right) "")))))))

;; What is about to be sent

(defun gossip-transfers--folder-p (form)
  "Whether FORM is about a folder."
  (file-directory-p (plist-get form :path)))

(defun gossip-transfers--form-lines (form)
  "The lines of FORM that there are."
  (cond ((not (gossip-transfers--folder-p form)) '(what say)) ((plist-get form :package) '(what as without say)) (t '(what as say))))

(defun gossip-transfers--form-amount (form)
  "What would go of the folder that FORM is about, if that is known."
  (let ((about (plist-get form :about)))
    (if (and (plist-get form :package) (plist-get form :ignored)) (plist-get about :kept) about)))

(defun gossip-transfers--write-form (form)
  "Insert FORM."
  (let* ((at (plist-get form :line)) (package (plist-get form :package)) (about (plist-get form :about)) (amount (gossip-transfers--form-amount form))
         (away (seq-remove (lambda (id) (gossip-ui--true (plist-get (gossip-ui--person id) :online))) (plist-get form :to))))
    (if-let* ((read (plist-get form :packing)))
        (let ((all (plist-get amount :size)))
          (insert "  Packing " (abbreviate-file-name (plist-get form :path)) "…\n\n  "
                  (if (and all (> all 0)) (let ((share (min 1.0 (/ (float read) all)))) (concat (gossip-ui--bar share 40) "  " (gossip-transfers--percent share)))
                    (gossip-ui--size read))
                  "\n"))
      (cl-flet* ((label (line name) (gossip-transfers--cell name 14 (if (eq line at) 'gossip-accent-face 'gossip-title-face)))
                 (choice (mark on what why)
                   (concat (propertize mark 'face (if on 'gossip-accent-face 'gossip-dim-face)) " "
                           (gossip-transfers--cell what 16 (if on 'gossip-title-face 'gossip-dim-face)) (gossip-ui--dim why) "\n"))
                 (dot (on) (if on "●" "○")))
        (dolist (line (gossip-transfers--form-lines form))
          (insert "  ")
          (pcase line
            ('what (insert (label line "What") (abbreviate-file-name (plist-get form :path)) (if about (gossip-ui--dim (concat "   " (gossip-transfers--amount about))) "") "\n\n"))
            ('as (insert (label line "Send it as") (choice (dot (not package)) (not package) "a folder" "easy to look through; programs arrive as plain files")
                         (make-string 16 ?\s) (choice (dot package) package "one package" "keeps what can run, links, dates and empty folders") "\n"))
            ('without
             (let ((less (if amount (- (or (plist-get about :size) 0) (or (plist-get amount :size) 0)) 0)) (on (plist-get form :ignored)))
               (insert (label line "Leave out") (choice (if on "✓" "·") on "ignored files" (concat "what .gitignore names, and .git" (if (> less 0) (format ": %s less" (gossip-ui--size less)) ""))) "\n")))
            ('say (insert (label line "Say with it") (if (string-empty-p (plist-get form :say)) (gossip-ui--dim "nothing") (gossip-ui--line (plist-get form :say))) "\n\n"))))
        (insert "  " (gossip-ui--dim (concat (if amount (concat (gossip-transfers--amount amount) (if package " to pack.  " " to each.  ")) "")
                                             (if away (format "%s %s it once back." (gossip-blobs--names away 40) (if (cdr away) "are offline and get" "is offline and gets")) "")))
                "\n")))))

;; The page below the blobs

(defun gossip-transfers--write ()
  "Insert what is below the blobs."
  (let* ((form gossip-transfers--form) (offer (gossip-transfers--offer)) (seen (gossip-transfers--seen)) (start (line-number-at-pos)) (rows (1- gossip-blobs--lines))
         (from (and seen (gossip-ui--from seen))) (chosen (gossip-transfers--to)) (at (or seen (gossip-transfers--picked))) (hand (gossip-transfers--at-hand)) (unpacks (gossip-ui--true (plist-get hand :unpacks))))
    (insert "  " (propertize (cond (form (concat "Send to " (gossip-blobs--names (plist-get form :to) (- (gossip-ui--width) 16))))
                                   (offer (format "%s wants to send you something" (gossip-ui--called from from)))
                                   (seen (format "%s %s %s" (car (gossip-transfers--what seen)) (car (gossip-transfers--arrow seen)) (gossip-transfers--device seen)))
                                   (t "Files"))
                             'face 'gossip-title-face)
            "\n")
    (cond (form (gossip-transfers--write-form form))
          (offer (gossip-transfers--write-offer offer (cdr gossip-transfers--look) rows))
          (seen (gossip-transfers--write-closely seen (cdr gossip-transfers--look) rows))
          (t (gossip-transfers--rows rows)))
    ;; What is below stays where it is.
    (insert (make-string (max 0 (- gossip-blobs--lines (- (line-number-at-pos) start))) ?\n))
    (insert "  "
            (cond ((or form seen) "")
                  (chosen (concat (propertize (concat "To " (gossip-blobs--names chosen (- (gossip-ui--width) 30))) 'face 'gossip-title-face)
                                  (gossip-ui--dim (concat "   s sends them something" (if unpacks "; its packages are unpacked" "")))))
                  (at (concat (propertize (gossip-transfers--device at) 'face (gossip-transfers--tint (gossip-transfers--with at)))
                              (gossip-ui--dim (format ": %s%s.  Sent by %s" (gossip-ui--how (gossip-ui--person (gossip-transfers--with at)))
                                                      (if unpacks ", its packages are unpacked" "") (gossip-transfers--sender at)))))
                  (t (gossip-ui--dim "Choose devices with ← → and SPC, or draw a loop round them.")))
            "\n\n  ")
    (gossip-blobs--write-keys
     (cond ((plist-get form :packing) '(("q" "don't send it" gossip-transfers-quit)))
           (form `(("TAB" "next line" gossip-transfers-next-line) ("SPC" "change" gossip-transfers-change)
                   ("RET" ,(if (and (plist-get form :package) (gossip-transfers--folder-p form)) "pack and send" "send") gossip-transfers-look) ("q" "back" gossip-transfers-quit)))
           (offer (append '(("y" "save" gossip-transfers-save))
                          (and (gossip-ui--true (plist-get offer :package)) '(("u" "save and unpack" gossip-transfers-unpack)))
                          '(("d" "decline" gossip-transfers-decline))
                          (and (gossip-ui--true (plist-get offer :package)) '(("U" "always unpack" gossip-transfers-always-unpack)))
                          '(("q" "later" gossip-transfers-quit))))
           (t (let ((stop (and at (gossip-transfers--ours-to-stop-p at)
                               `(("p" ,(if (gossip-transfers--is at "paused") "go on" "pause") gossip-transfers-pause) ("x" "stop" gossip-transfers-stop)))))
                (if seen `(,@(and (plist-get at :paths) (not (gossip-ui--true (plist-get at :gone))) '(("o" "open where it is" gossip-transfers-show)))
                           ,@stop ("q" "back to all" gossip-transfers-quit))
                  `(("s" "send files" gossip-transfers-send) ("RET" "look inside" gossip-transfers-look) ,@stop
                    ("m" "messages" gossip-everyone) ("SPC" "choose" gossip-blobs-choose)
                    ,@(and hand `(("U" ,(if unpacks "don't unpack" "always unpack") gossip-transfers-always-unpack)))
                    ("?" "more" gossip-menu)))))))))

;; By hand

(defun gossip-transfers--move (by)
  "Go BY files further down."
  (let ((all gossip-transfers--list))
    (when (and all (not gossip-transfers--look) (not gossip-transfers--form))
      (setq gossip-transfers--pick (plist-get (nth (mod (+ by (seq-position all (gossip-transfers--picked) #'eq)) (length all)) all) :key))
      (gossip-blobs--draw))))

(defun gossip-transfers-next () "Go to the next file." (interactive nil gossip-transfers-mode) (gossip-transfers--move 1))
(defun gossip-transfers-previous () "Go to the previous file." (interactive nil gossip-transfers-mode) (gossip-transfers--move -1))

(defun gossip-transfers-mouse (event)
  "Go to the file that was clicked on with EVENT."
  (interactive "e" gossip-transfers-mode)
  (when-let* ((key (get-text-property (posn-point (event-start event)) 'gossip-file)))
    (setq gossip-transfers--pick key)
    (gossip-blobs--draw)))

(defun gossip-transfers--look-at (f)
  "Look at F closely, and into it."
  (let* ((look (list (plist-get f :key))) (buffer (current-buffer)) (path (car (append (plist-get f :paths) nil)))
         ;; gossipd has it as long as it is on offer or on its way.
         (what (cond ((or (not (gossip-ui--true (plist-get f :package))) (gossip-ui--true (plist-get f :unpacked)) (gossip-ui--true (plist-get f :gone))) nil)
                     ((gossip-transfers--is f "asked") (list :id (plist-get f :offer-id)))
                     ((and (gossip-transfers--ours-to-stop-p f) (plist-get f :transfer-id)) (list :id (plist-get f :transfer-id)))
                     (path (list :path path)))))
    (setq gossip-transfers--look look)
    (when what
      (cl-flet ((show (inside)
                  (setcdr look inside)
                  (when (buffer-live-p buffer) (with-current-buffer buffer (gossip-blobs--go)))))
        (gossip-ui--ask 'file/inside what #'show (lambda (err) (show (list :error (plist-get err :message)))))))))

(defun gossip-transfers-look ()
  "Look at the file at hand closely; or send what is about to be sent."
  (interactive nil gossip-transfers-mode)
  (cond (gossip-transfers--form (gossip-transfers--send-form))
        ((gossip-transfers--seen))
        (t (gossip-transfers--look-at (or (gossip-transfers--picked) (user-error "Nothing was sent or received yet")))))
  (gossip-blobs--draw))

(defun gossip-transfers-quit ()
  "Go back: from what is about to be sent, from one file, or from the page."
  (interactive nil gossip-transfers-mode)
  (cond (gossip-transfers--form (setq gossip-transfers--form nil) (gossip-blobs--draw))
        (gossip-transfers--look
         (when-let* ((offer (gossip-transfers--offer))) (push (plist-get offer :key) gossip-transfers--later))
         (setq gossip-transfers--look nil)
         (gossip-blobs--draw))
        (t (gossip-blobs-quit))))

(defun gossip-transfers--answer (accept unpack)
  "ACCEPT the file that waits for an answer or not, and UNPACK it or not."
  (let ((f (or (gossip-transfers--offer) (user-error "No file waits here for your answer: RET on one shows it"))))
    (when (< (- (float-time) gossip-transfers--answered) 0.7) (user-error "That was for the one before: press it again for this one"))
    (gossip-ensure)
    (gossip-ui--ask 'file/respond (list :id (plist-get f :offer-id) :accept (if accept t :json-false) :unpack (if unpack t :json-false)) #'ignore)
    (plist-put f :state (if accept "saving" "declined"))
    (setq gossip-transfers--look nil gossip-transfers--answered (float-time))
    (gossip-blobs--draw)))

(defun gossip-transfers-save () "Save the file you were sent." (interactive nil gossip-transfers-mode) (gossip-transfers--answer t nil))
(defun gossip-transfers-decline () "Decline the file you were sent; its sender is told." (interactive nil gossip-transfers-mode) (gossip-transfers--answer nil nil))

(defun gossip-transfers--package ()
  "The package that waits for an answer."
  (let ((f (gossip-transfers--offer)))
    (if (gossip-ui--true (plist-get f :package)) f (user-error "No package waits here for your answer"))))

(defun gossip-transfers-unpack ()
  "Save the package you were sent, unpacked."
  (interactive nil gossip-transfers-mode)
  (when (gossip-transfers--package) (gossip-transfers--answer t t)))

(defun gossip-transfers--at-hand ()
  "The device that is chosen, or whom the keys are on, or of the file at hand."
  (let ((to (gossip-transfers--to)) (f (or (gossip-transfers--seen) (gossip-transfers--picked))))
    (and (not (cdr to)) (or to f)
         (gossip-ui--person (if to (car to) (gossip-transfers--with f))))))

(defun gossip-transfers-always-unpack ()
  "Unpack packages from the device at hand without asking, or no more.
If one of them waits for an answer, it is unpacked, too."
  (interactive nil gossip-transfers-mode)
  (let* ((offer (gossip-transfers--offer)) (f (and offer (gossip-transfers--package)))
         (device (or (if f (gossip-ui--person (gossip-transfers--with f)) (gossip-transfers--at-hand)) (user-error "Choose one device first")))
         (on (or f (not (gossip-ui--true (plist-get device :unpacks))))))
    (when f (gossip-transfers--answer t t))
    (gossip-ui--ask 'contact/setUnpack (list :id (plist-get device :id) :on (if on t :json-false))
                    (lambda (_) (message "Packages from %s are %s" (gossip-ui--name device) (if on "unpacked without asking" "saved as they come"))))))

(defun gossip-transfers--act (does)
  "Do what DOES gives for its state to the file at hand, which has to be ours."
  (let* ((f (or (gossip-transfers--seen) (gossip-transfers--picked) (user-error "Nothing was sent or received yet"))) (name (car (gossip-transfers--what f)))
         (from (gossip-ui--from f)))
    (cond ((gossip-transfers--is f "here") (user-error "%s is here already" name))
          ((gossip-transfers--is f "done") (user-error "%s is there already" name))
          ((gossip-transfers--is f "failed" "stopped" "declined" "missing") (user-error "%s is not on its way" name))
          ((not (gossip-transfers--mine-p f)) (user-error "%s sends it, and only they can hold it back" (gossip-ui--called from from))))
    (gossip-ensure)
    (gossip-ui--ask (funcall does (plist-get f :state)) (list :id (plist-get f :transfer-id)) #'ignore)))

(defun gossip-transfers-pause ()
  "Hold back the file at hand, or let it go on."
  (interactive nil gossip-transfers-mode)
  (gossip-transfers--act (lambda (state) (if (equal state "paused") 'transfer/resume 'transfer/pause))))

(defun gossip-transfers-stop ()
  "Stop sending the file at hand, for good."
  (interactive nil gossip-transfers-mode)
  (gossip-transfers--act (lambda (_) 'transfer/stop)))

(defun gossip-transfers-show ()
  "Show the file at hand where it is, in Dired."
  (interactive nil gossip-transfers-mode)
  (let* ((f (or (gossip-transfers--seen) (gossip-transfers--picked))) (path (car (append (plist-get f :paths) nil))))
    (if (and path (file-exists-p path)) (dired-jump nil path)
      (user-error "%s is not on this computer" (if f (car (gossip-transfers--what f)) "It")))))

;; Sending

(defun gossip-transfers--to ()
  "Whom a file would go to: those who are chosen, or whom the keys are on."
  (or (gossip-tank--chosen gossip-blobs--tank) (and gossip-blobs--at (list gossip-blobs--at))))

(defun gossip-transfers--read-path (form)
  "Ask what to send with FORM, and how much that is."
  (let ((path (expand-file-name (directory-file-name (read-file-name (format "Send to %s: " (gossip-blobs--names (plist-get form :to))) nil nil t))))
        (buffer (current-buffer)))
    (plist-put form :path path)
    (plist-put form :about nil)
    (when (file-directory-p path)
      (gossip-ui--ask 'file/look (list :path path)
                      (lambda (about)
                        (when (equal path (plist-get form :path)) (plist-put form :about about))
                        (when (buffer-live-p buffer) (with-current-buffer buffer (gossip-blobs--go))))
                      #'ignore))))

(defun gossip-transfers-send ()
  "Send a file or folder to the devices that are chosen."
  (interactive nil gossip-transfers-mode)
  (unless gossip-transfers--form
    (let ((form (list :to (copy-sequence (or (gossip-transfers--to) (user-error "Choose who it is for first: with ← → and SPC, or a loop round them")))
                      :path nil :package t :ignored t :say "" :line 'what :about nil :packing nil)))
      (gossip-transfers--read-path form)
      (setq gossip-transfers--form form)
      (gossip-blobs--draw))))

(defun gossip-transfers-next-line ()
  "Go to the next line of what is about to be sent, or else to the next device."
  (interactive nil gossip-transfers-mode)
  (if (not gossip-transfers--form) (gossip-blobs-next)
    (let ((lines (gossip-transfers--form-lines gossip-transfers--form)))
      (plist-put gossip-transfers--form :line (or (cadr (memq (plist-get gossip-transfers--form :line) lines)) (car lines)))
      (gossip-blobs--draw))))

(defun gossip-transfers-change ()
  "Change the line at hand of what is about to be sent, or else choose a device."
  (interactive nil gossip-transfers-mode)
  (let ((form gossip-transfers--form))
    (cond ((not form) (gossip-blobs-choose))
          ((plist-get form :packing))
          (t (pcase (plist-get form :line)
               ('as (plist-put form :package (not (plist-get form :package))))
               ('without (plist-put form :ignored (not (plist-get form :ignored))))
               ('say (plist-put form :say (string-trim (read-string "Say with it: " (plist-get form :say)))))
               (_ (gossip-transfers--read-path form)))
             (gossip-blobs--draw)))))

(defun gossip-transfers--send-form ()
  "Send what the form says, packed first if it is to be."
  (let ((form gossip-transfers--form) (buffer (current-buffer)))
    (gossip-ensure)
    (cond ((plist-get form :packing))
          ((not (file-exists-p (plist-get form :path))) (user-error "There is no such file or folder any more"))
          ((not (and (plist-get form :package) (gossip-transfers--folder-p form))) (gossip-transfers--send form (plist-get form :path)))
          (t (plist-put form :packing 0)
             (cl-flet ((here (then)
                         ;; Nothing is sent if it was given up meanwhile.
                         (lambda (reply)
                           (when (buffer-live-p buffer)
                             (with-current-buffer buffer
                               (when (eq form gossip-transfers--form)
                                 (plist-put form :packing nil)
                                 (funcall then reply)
                                 (gossip-blobs--go)))))))
               (gossip-ui--ask 'file/pack (list :path (plist-get form :path) :ignored (if (plist-get form :ignored) t :json-false))
                               (here (lambda (reply) (gossip-transfers--send form (plist-get reply :path)) (gossip-blobs--draw)))
                               (here (lambda (err) (message "gossip: %s" (gossip-ui--line (plist-get err :message)))))))))))

(defun gossip-transfers--send (form path)
  "Send PATH to those FORM is for, with what it says."
  (dolist (to (plist-get form :to))
    (gossip-ui--ask 'blob/send (list :to to :path path) #'ignore)
    (unless (string-empty-p (plist-get form :say))
      (gossip-ui--ask 'msg/send (list :to to :kind "chat" :body (plist-get form :say)) #'ignore)))
  ;; The cursor goes to the new one.
  (setq gossip-transfers--form nil gossip-transfers--pick nil)
  (gossip-blobs--choose nil))

(provide 'gossip-transfers)
;;; gossip-transfers.el ends here
